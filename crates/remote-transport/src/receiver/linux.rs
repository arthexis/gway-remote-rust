//! Durable Linux execution for a trusted node-local receiver.
use super::*;
use remote_auth::{PinnedEndpoint, PrincipalId, RequestKind, RequestOwner};
use remote_ledger::{
    ClaimOutcome, CompletedLinuxExecution, DispatchEvidence, LedgerError, LedgerState,
    LinuxRecovery, LinuxRuntimeError, LinuxTreeSlot, RequestBinding, WorkerEvidence, WriterSession,
};
use remote_protocol::{
    ActiveState, CancelObservation, ExecutionProfile, LEGACY_RUNTIME_SECONDS, LegacyCursor,
    OutputChunk, ProfileBinding, ProfileWireVersion, ResultObservation, ShellCommand,
    StartObservation, StartRejection,
};
use remote_runtime::linux::{Cancel, CgroupRoot};
use std::{
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Protected installation policy for first profile admission. Historical
/// assignments are always handled through the original ledger binding.
#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinuxProfilePolicy {
    CanaryV2Standard,
    LaboratoryV2V3,
}

impl LinuxProfilePolicy {
    fn admits(self, binding: ProfileBinding) -> bool {
        match self {
            Self::CanaryV2Standard => {
                binding
                    == ProfileBinding::new(
                        ExecutionProfile::Standard,
                        ProfileWireVersion::RuntimeOnly,
                    )
            }
            Self::LaboratoryV2V3 => true,
        }
    }
}

struct Active {
    id: RequestId,
    cancel: Cancel,
}

struct State {
    writer: WriterSession,
    active: Option<Active>,
    shutting_down: bool,
}

#[derive(Clone)]
enum Mode {
    Direct,
    Contained {
        root: Arc<CgroupRoot>,
        account: (u32, u32),
        retain_output: bool,
    },
}

impl Mode {
    fn retains_output(&self) -> bool {
        matches!(
            self,
            Self::Contained {
                retain_output: true,
                ..
            }
        )
    }

    fn recover(
        &self,
        writer: &mut WriterSession,
        id: RequestId,
        now: i64,
    ) -> Result<LinuxRecovery, LinuxRuntimeError> {
        match self {
            Self::Direct => writer.recover_linux(id, now),
            Self::Contained { root, .. } => writer.recover_linux_tree(root, id, now),
        }
    }
}

/// Keep this backend across calls in one trusted receiver process. The
/// prepared-command callback must select the authorized command and, in
/// direct mode, restrict it to a child with no descendants. It supplies a positive execution duration and
/// leaves cwd, environment and account settings under installation control.
/// Protected installation configuration controls private terminal output.
pub struct LinuxCanaryBackend<F> {
    shared: Arc<Mutex<State>>,
    worker: Option<JoinHandle<()>>,
    endpoint: PinnedEndpoint,
    principal: PrincipalId,
    mode: Mode,
    profile_policy: Option<LinuxProfilePolicy>,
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
            mode: Mode::Direct,
            profile_policy: None,
            prepare,
        }
    }

    /// Construct inside the trusted broker with a protected cgroup root
    /// and a dedicated ledger. The root and workload account are installation
    /// configuration. They are never selected by an incoming request.
    pub fn new_contained(
        writer: WriterSession,
        endpoint: PinnedEndpoint,
        principal: PrincipalId,
        root: CgroupRoot,
        account: (u32, u32),
        prepare: F,
    ) -> Result<Self, DurableExecutionError> {
        Self::contained(writer, endpoint, principal, root, account, prepare, false)
    }

    /// Opt into private terminal output on a new-format node ledger.
    pub fn new_contained_retaining_output(
        writer: WriterSession,
        endpoint: PinnedEndpoint,
        principal: PrincipalId,
        root: CgroupRoot,
        account: (u32, u32),
        prepare: F,
    ) -> Result<Self, DurableExecutionError> {
        Self::contained(writer, endpoint, principal, root, account, prepare, true)
    }

    /// Explicit installation opt-in on a fresh pressure-evidence ledger.
    pub fn new_contained_profiled(
        writer: WriterSession,
        endpoint: PinnedEndpoint,
        principal: PrincipalId,
        root: CgroupRoot,
        account: (u32, u32),
        prepare: F,
        policy: LinuxProfilePolicy,
    ) -> Result<Self, DurableExecutionError> {
        if !writer.supports_linux_resources() {
            return Err(DurableExecutionError::Ledger(LedgerError::InvalidSchema));
        }
        root.enable_profile_controllers()
            .map_err(|_| DurableExecutionError::Runtime)?;
        let mut backend = Self::new_contained_retaining_output(
            writer, endpoint, principal, root, account, prepare,
        )?;
        backend.profile_policy = Some(policy);
        Ok(backend)
    }

    fn contained(
        mut writer: WriterSession,
        endpoint: PinnedEndpoint,
        principal: PrincipalId,
        root: CgroupRoot,
        account: (u32, u32),
        prepare: F,
        retain_output: bool,
    ) -> Result<Self, DurableExecutionError> {
        use DurableExecutionError::{Ledger, Runtime};
        if account.0 == 0 || account.1 == 0 {
            return Err(Runtime);
        }
        if retain_output && !writer.supports_linux_output() {
            return Err(Ledger(LedgerError::InvalidSchema));
        }
        if writer.supports_linux_output() {
            writer.expire_linux_output(utc_now()?).map_err(Ledger)?;
        }
        let slot = writer.linux_tree_slot(&root).map_err(Ledger)?;
        let mut backend = Self::new(writer, endpoint, principal, prepare);
        backend.mode = Mode::Contained {
            root: Arc::new(root),
            account,
            retain_output,
        };
        if let LinuxTreeSlot::Active {
            id,
            group,
            expires_at,
            cancel_requested,
        } = slot
        {
            let now = utc_now()?;
            let remaining = u64::try_from(expires_at.saturating_sub(now)).unwrap_or(0);
            let deadline = Instant::now()
                .checked_add(Duration::from_micros(remaining))
                .ok_or(Runtime)?;
            let cancel = Cancel::new().map_err(|_| Runtime)?;
            if cancel_requested {
                cancel.request().map_err(|_| Runtime)?;
            }
            let shared = Arc::clone(&backend.shared);
            let mut state = shared.lock().map_err(|_| Runtime)?;
            let group = Arc::new(group);
            let recovery_group = Arc::clone(&group);
            let stop = cancel.clone();
            let worker = spawn_worker(&shared, &backend.mode, id, move || {
                if recovery_group.wait_empty(deadline, &stop).is_err() {
                    let _ = recovery_group.kill();
                }
                None
            })
            .inspect_err(|_| {
                let _ = group.kill();
            })?;
            backend.worker = Some(worker);
            state.active = Some(Active { id, cancel });
        }
        Ok(backend)
    }

    pub fn reap_expired_output(&self) -> Result<(), DurableExecutionError> {
        let mut state = self
            .shared
            .lock()
            .map_err(|_| DurableExecutionError::Runtime)?;
        if state.writer.supports_linux_output() {
            state
                .writer
                .expire_linux_output(utc_now()?)
                .map_err(DurableExecutionError::Ledger)?;
        }
        Ok(())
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
        command_text: &ShellCommand,
        profile: Option<ProfileBinding>,
    ) -> Result<NodeObservation, DurableExecutionError> {
        use DurableExecutionError::{Ledger, Runtime, Uncertain};
        let id = request.request_id();
        let binding = RequestBinding::execution(self.owner(id, profile), command_text, profile)
            .map_err(Ledger)?;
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
                            self.mode
                                .recover(&mut state.writer, id, now)
                                .map_err(backend_error)?,
                            LinuxRecovery::Active(_) | LinuxRecovery::ActiveTree(_)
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
        let eligible = profile.is_none_or(|binding| {
            self.profile_policy
                .is_some_and(|policy| policy.admits(binding))
        });
        let occupied = state.active.is_some()
            || (eligible
                && match &self.mode {
                    Mode::Direct => state.writer.linux_slot_occupied().map_err(Ledger)?,
                    Mode::Contained { root, .. } => !matches!(
                        state.writer.linux_tree_slot(root).map_err(Ledger)?,
                        LinuxTreeSlot::Empty
                    ),
                });
        let prepared = if eligible && !occupied {
            (self.prepare)(request)
        } else {
            None
        };
        let prepared = prepared.filter(|(_, duration)| !duration.is_zero());
        if eligible && !occupied && prepared.is_none() {
            return Err(Runtime);
        }
        let cancel = Cancel::new().map_err(|_| Runtime)?;
        let duration = prepared
            .as_ref()
            .map_or(maximum, |(_, duration)| (*duration).min(maximum));
        let now = utc_now()?;
        let admitted = Instant::now();
        let persisted_duration = match self.mode {
            Mode::Direct => maximum,
            Mode::Contained { .. } => duration,
        };
        let micros = i64::try_from(persisted_duration.as_micros())
            .map_err(|_| Runtime)?
            .max(1);
        let expires = now.checked_add(micros).ok_or(Runtime)?;
        let ClaimOutcome::Claimed(claim) = state
            .writer
            .reserve_and_claim(&binding, now, expires)
            .map_err(Ledger)?
        else {
            return Err(Uncertain);
        };
        let Some((mut command, _)) = prepared else {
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
        if profile.is_some() {
            // This is the exact command used to construct the durable binding.
            // Installation preparation selects the deadline, not a replacement payload.
            command = Command::new("/bin/sh");
            command.args(["-c", command_text.as_str()]);
        }
        let deadline = match self.mode {
            Mode::Direct => Instant::now(),
            Mode::Contained { .. } => admitted,
        } + duration;
        let execution = match &self.mode {
            Mode::Direct => {
                command
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                state.writer.launch_linux(claim, &mut command, now)
            }
            Mode::Contained {
                root,
                account,
                retain_output,
            } => {
                if profile.is_some() {
                    state
                        .writer
                        .launch_linux_tree_profiled(claim, root, &command, *account, now)
                } else if *retain_output {
                    state
                        .writer
                        .launch_linux_tree_retained(claim, root, &command, *account, now)
                } else {
                    state
                        .writer
                        .launch_linux_tree(claim, root, &command, *account, now)
                }
            }
        };
        let execution = match execution {
            Ok(execution) => execution,
            Err(LinuxRuntimeError::Ledger(LedgerError::Capacity)) if profile.is_some() => {
                let current = state.writer.get(id).map_err(Ledger)?;
                if let Some(LedgerState::Rejected(reason)) = current.map(|row| row.state()) {
                    return Ok(NodeObservation::Start(StartObservation::Rejected(reason)));
                }
                return Err(Ledger(LedgerError::Capacity));
            }
            Err(error) => return Err(backend_error(error)),
        };
        let stop = cancel.clone();
        let worker = spawn_worker(&shared, &self.mode, id, move || {
            execution.wait(deadline, &stop).ok()
        })?;
        state.active = Some(Active { id, cancel });
        self.worker = Some(worker);
        Ok(accepted())
    }

    fn followup(
        &self,
        request: &LegacyRequest,
        profile: Option<ProfileBinding>,
        cursor: Option<LegacyCursor>,
    ) -> Result<NodeObservation, DurableExecutionError> {
        let cancel = cursor.is_none();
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
                let signal = active.cancel.clone();
                if matches!(self.mode, Mode::Contained { .. }) {
                    record_cancel(&mut state.writer, request, prior.binding())?;
                }
                signal.request().map_err(|_| Uncertain)?;
                return Ok(NodeObservation::Cancel(CancelObservation::Requested));
            }
            return Ok(running());
        }
        let recovery = self
            .mode
            .recover(&mut state.writer, id, utc_now()?)
            .map_err(backend_error)?;
        if cancel {
            if let LinuxRecovery::ActiveTree(group) = recovery {
                record_cancel(&mut state.writer, request, prior.binding())?;
                group.kill().map_err(|_| Uncertain)?;
                return Ok(NodeObservation::Cancel(CancelObservation::Requested));
            }
            return Err(Uncertain);
        }
        if matches!(
            recovery,
            LinuxRecovery::Active(_) | LinuxRecovery::ActiveTree(_)
        ) {
            return Ok(running());
        }
        if state.writer.supports_linux_output()
            && let Some(cursor) = cursor
            && let Some(result) = state
                .writer
                .retained_linux_result(prior.binding(), cursor, utc_now()?)
                .map_err(Ledger)?
        {
            return Ok(NodeObservation::Result(result));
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
            LegacyOperation::Result { cursor } => self.followup(request, None, Some(*cursor)),
            LegacyOperation::ResultProfile { binding, cursor } => {
                self.followup(request, Some(*binding), Some(*cursor))
            }
            LegacyOperation::Cancel => self.followup(request, None, None),
            LegacyOperation::CancelProfile { binding } => {
                self.followup(request, Some(*binding), None)
            }
            _ => Err(DurableExecutionError::Wire(
                ProtocolError::UnsupportedOperation,
            )),
        }
    }
}

fn record_cancel(
    writer: &mut WriterSession,
    request: &LegacyRequest,
    binding: &RequestBinding,
) -> Result<(), DurableExecutionError> {
    let observation = NodeObservation::Cancel(CancelObservation::Requested);
    let frame =
        NodeReply::encode_for(request, &observation).map_err(DurableExecutionError::Wire)?;
    let reply = NodeReply::decode_for(request, &frame).map_err(DurableExecutionError::Wire)?;
    writer
        .reconcile_local(binding, &reply, utc_now()?)
        .map_err(DurableExecutionError::Ledger)?;
    Ok(())
}

fn spawn_worker(
    shared: &Arc<Mutex<State>>,
    mode: &Mode,
    id: RequestId,
    wait: impl FnOnce() -> Option<CompletedLinuxExecution> + Send + 'static,
) -> Result<JoinHandle<()>, DurableExecutionError> {
    let shared = Arc::clone(shared);
    let mode = mode.clone();
    thread::Builder::new()
        .name("gway-linux-supervisor".into())
        .spawn(move || {
            let completion = wait();
            if let Ok(mut state) = shared.lock() {
                if let Ok(now) = utc_now() {
                    // Local shutdown and recovered groups supply no new
                    // terminal outcome for the original request.
                    let stored = !state.shutting_down
                        && completion.is_some_and(|exit| {
                            if mode.retains_output() {
                                exit.persist_retained(&mut state.writer, now).is_ok()
                            } else {
                                exit.persist(&mut state.writer, now).is_ok()
                            }
                        });
                    if !stored {
                        let _ = mode.recover(&mut state.writer, id, now);
                    }
                }
                state.active = None;
            }
        })
        .map_err(|_| DurableExecutionError::Uncertain)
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
