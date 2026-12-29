//! Laboratory bridge for one direct Linux child. No shell construction or
//! external service activation.
use super::*;
use remote_auth::{PinnedEndpoint, PrincipalId, RequestKind, RequestOwner};
use remote_ledger::{
    ClaimOutcome, DispatchEvidence, LedgerError, LedgerState, LinuxRecovery, LinuxRuntimeError,
    RequestBinding, WorkerEvidence, WriterSession,
};
use remote_protocol::{
    ActiveState, CancelObservation, LEGACY_RUNTIME_SECONDS, OutputChunk, ProfileBinding,
    ResultObservation, ShellCommand, StartObservation, StartRejection,
};
use remote_runtime::linux::Cancel;
use std::{
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

struct Active {
    id: RequestId,
    cancel: Cancel,
}

struct State {
    writer: WriterSession,
    active: Option<Active>,
    shutting_down: bool,
}

/// Keep this backend across calls in one trusted receiver process. The
/// prepared-command callback must select authorized direct canary children
/// with no descendants. It supplies a positive execution duration and
/// leaves cwd, environment and account settings under installation control.
/// Stdio is discarded for this increment. No durable output is retained.
pub struct LinuxCanaryBackend<F> {
    shared: Arc<Mutex<State>>,
    worker: Option<JoinHandle<()>>,
    endpoint: PinnedEndpoint,
    principal: PrincipalId,
    prepare: F,
}

impl<F> LinuxCanaryBackend<F>
where
    F: FnMut(&LegacyRequest) -> Option<(Command, Duration)>,
{
    pub fn new(
        writer: WriterSession,
        endpoint: PinnedEndpoint,
        principal: PrincipalId,
        prepare: F,
    ) -> Self {
        Self {
            shared: Arc::new(Mutex::new(State {
                writer,
                active: None,
                shutting_down: false,
            })),
            worker: None,
            endpoint,
            principal,
            prepare,
        }
    }

    fn owner(&self, id: RequestId, profile: Option<ProfileBinding>) -> RequestOwner {
        let kind = if profile.is_some() {
            RequestKind::ProfiledExecution
        } else {
            RequestKind::OrdinaryExecution
        };
        RequestOwner::from_trusted_ledger(
            id,
            self.principal,
            self.endpoint.node().clone(),
            self.endpoint.host_key(),
            kind,
        )
    }

    fn submit(
        &mut self,
        request: &LegacyRequest,
        command: &ShellCommand,
        profile: Option<ProfileBinding>,
    ) -> Result<NodeObservation, DurableExecutionError> {
        use DurableExecutionError::{Ledger, Runtime, Uncertain};
        let id = request.request_id();
        let binding =
            RequestBinding::execution(self.owner(id, profile), command, profile).map_err(Ledger)?;
        let shared = Arc::clone(&self.shared);
        let mut state = shared.lock().map_err(|_| Runtime)?;
        let now = utc_now()?;
        if let Some(prior) = state.writer.get(id).map_err(Ledger)? {
            if prior.binding() != &binding {
                return Err(Ledger(LedgerError::BindingMismatch));
            }
            return match prior.state() {
                LedgerState::Rejected(reason) => {
                    Ok(NodeObservation::Start(StartObservation::Rejected(reason)))
                }
                LedgerState::Terminal(_)
                    if prior.worker_evidence() != WorkerEvidence::HistoricalTerminal =>
                {
                    Ok(accepted())
                }
                LedgerState::Dispatching | LedgerState::Dispatched | LedgerState::Uncertain => {
                    if state.active.as_ref().is_some_and(|job| job.id == id)
                        || matches!(
                            state.writer.recover_linux(id, now).map_err(backend_error)?,
                            LinuxRecovery::Active(_)
                        )
                    {
                        Ok(accepted())
                    } else {
                        Err(Uncertain)
                    }
                }
                _ => Err(Uncertain),
            };
        }
        let maximum = Duration::from_secs(u64::from(
            profile.map_or(LEGACY_RUNTIME_SECONDS, ProfileBinding::runtime_seconds),
        ));
        let occupied = state.active.is_some()
            || (profile.is_none() && state.writer.linux_slot_occupied().map_err(Ledger)?);
        let prepared = if !occupied && profile.is_none() {
            (self.prepare)(request)
        } else {
            None
        };
        let prepared = prepared.filter(|(_, duration)| !duration.is_zero());
        if profile.is_none() && !occupied && prepared.is_none() {
            return Err(Runtime);
        }
        let cancel = Cancel::new().map_err(|_| Runtime)?;
        let now = utc_now()?;
        let expires = now.checked_add(maximum.as_micros() as i64).ok_or(Runtime)?;
        let ClaimOutcome::Claimed(claim) = state
            .writer
            .reserve_and_claim(&binding, now, expires)
            .map_err(Ledger)?
        else {
            return Err(Uncertain);
        };
        let Some((mut command, duration)) = prepared else {
            let reason = if profile.is_some() {
                StartRejection::CapacityOrAdmission
            } else {
                StartRejection::CapacityExhausted
            };
            state
                .writer
                .record_dispatch(claim, DispatchEvidence::Rejected(reason), now)
                .map_err(Ledger)?;
            return Ok(NodeObservation::Start(StartObservation::Rejected(reason)));
        };
        let deadline = Instant::now() + duration.min(maximum);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let execution = state
            .writer
            .launch_linux(claim, &mut command, now)
            .map_err(backend_error)?;
        let stop = cancel.clone();
        let worker_state = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("gway-direct-child".into())
            .spawn(move || {
                let exit = execution.wait(deadline, &stop);
                if let Ok(mut state) = worker_state.lock() {
                    if let Ok(now) = utc_now() {
                        // Shutdown signals are local cleanup, not a legacy
                        // cancellation observation. Keep the consumed claim.
                        if !state.shutting_down
                            && let Ok(completed) = exit
                        {
                            if completed.persist(&mut state.writer, now).is_err() {
                                let _ = state.writer.recover_linux(id, now);
                            }
                        } else {
                            let _ = state.writer.recover_linux(id, now);
                        }
                    }
                    state.active = None;
                }
            })
            .map_err(|_| Uncertain)?;
        state.active = Some(Active { id, cancel });
        self.worker = Some(worker);
        Ok(accepted())
    }

    fn followup(
        &self,
        request: &LegacyRequest,
        profile: Option<ProfileBinding>,
        cancel: bool,
    ) -> Result<NodeObservation, DurableExecutionError> {
        use DurableExecutionError::{Ledger, Runtime, Uncertain};
        let id = request.request_id();
        let mut state = self.shared.lock().map_err(|_| Runtime)?;
        let prior = state
            .writer
            .get(id)
            .map_err(Ledger)?
            .ok_or(Ledger(LedgerError::UnknownRequest))?;
        if prior.binding().owner() != &self.owner(id, profile)
            || prior.binding().profile() != profile
            || prior.binding().become_requested()
            || prior.binding().context_requested()
        {
            return Err(Ledger(LedgerError::BindingMismatch));
        }
        if let LedgerState::Terminal(terminal) = prior.state()
            && cancel
        {
            return Ok(NodeObservation::Cancel(CancelObservation::Terminal(
                terminal,
            )));
        }
        if !matches!(prior.state(), LedgerState::Terminal(_))
            && let Some(active) = state.active.as_ref().filter(|job| job.id == id)
        {
            if cancel {
                active.cancel.request().map_err(|_| Uncertain)?;
                return Ok(NodeObservation::Cancel(CancelObservation::Requested));
            }
            return Ok(running());
        }
        let recovery = state
            .writer
            .recover_linux(id, utc_now()?)
            .map_err(backend_error)?;
        if cancel {
            return Err(Uncertain);
        }
        if matches!(recovery, LinuxRecovery::Active(_)) {
            return Ok(running());
        }
        recovery
            .receipt()
            .map(NodeObservation::Result)
            .ok_or(Uncertain)
    }
}

impl<F> Drop for LinuxCanaryBackend<F> {
    fn drop(&mut self) {
        {
            let mut state = self
                .shared
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.shutting_down = true;
            if let Some(active) = &state.active {
                let _ = active.cancel.request();
            }
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl<F> LegacyExecutionBackend for LinuxCanaryBackend<F>
where
    F: FnMut(&LegacyRequest) -> Option<(Command, Duration)>,
{
    type Error = DurableExecutionError;
    fn dispatch(&mut self, request: &LegacyRequest) -> Result<NodeObservation, Self::Error> {
        if request.node() != self.endpoint.node() {
            return Err(DurableExecutionError::Ledger(LedgerError::BindingMismatch));
        }
        match request.operation() {
            LegacyOperation::Submit { command } => self.submit(request, command, None),
            LegacyOperation::SubmitProfile { command, binding } => {
                self.submit(request, command, Some(*binding))
            }
            LegacyOperation::Result { .. } => self.followup(request, None, false),
            LegacyOperation::ResultProfile { binding, .. } => {
                self.followup(request, Some(*binding), false)
            }
            LegacyOperation::Cancel => self.followup(request, None, true),
            LegacyOperation::CancelProfile { binding } => {
                self.followup(request, Some(*binding), true)
            }
            _ => Err(DurableExecutionError::Wire(
                ProtocolError::UnsupportedOperation,
            )),
        }
    }
}

fn backend_error(error: LinuxRuntimeError) -> DurableExecutionError {
    match error {
        LinuxRuntimeError::Ledger(error) => DurableExecutionError::Ledger(error),
        LinuxRuntimeError::Process => DurableExecutionError::Uncertain,
    }
}

fn utc_now() -> Result<i64, DurableExecutionError> {
    let unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| DurableExecutionError::Runtime)?;
    i64::try_from(unix.as_micros()).map_err(|_| DurableExecutionError::Runtime)
}

fn accepted() -> NodeObservation {
    NodeObservation::Start(StartObservation::Accepted)
}

fn running() -> NodeObservation {
    NodeObservation::Result(ResultObservation::Active {
        state: ActiveState::Running,
        output: OutputChunk::new(String::new(), String::new(), true, None),
        started_at: None,
        progress: None,
    })
}
