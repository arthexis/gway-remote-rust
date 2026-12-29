//! Durable lifecycle adapter for a trusted local runtime.
use super::*;
use remote_auth::{PinnedEndpoint, PrincipalId, RequestKind, RequestOwner};
use remote_ledger::{
    ClaimOutcome, DispatchEvidence, LedgerError, LedgerState, RequestBinding, WorkerEvidence,
    WriterSession,
};
use remote_protocol::{
    CancelObservation, ProfileBinding, ResultObservation, ShellCommand, StartObservation,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DurableExecutionError {
    Ledger(LedgerError),
    Wire(ProtocolError),
    Runtime,
    Uncertain,
}

/// Adapt the existing ledger to an enrolled node's forced command. The
/// trusted host supplies its pinned endpoint and a stable local principal
/// namespace for the authenticated gateway session. No identity is taken
/// from the request. Each instance handles one request clock interval.
pub struct DurableExecutionBackend<'a, B> {
    writer: &'a mut WriterSession,
    runtime: &'a mut B,
    endpoint: &'a PinnedEndpoint,
    principal: PrincipalId,
    now: i64,
    expires: i64,
}

impl<'a, B: LegacyExecutionBackend> DurableExecutionBackend<'a, B> {
    pub fn new(
        writer: &'a mut WriterSession,
        runtime: &'a mut B,
        endpoint: &'a PinnedEndpoint,
        principal: PrincipalId,
        now: i64,
        expires: i64,
    ) -> Self {
        Self {
            writer,
            runtime,
            endpoint,
            principal,
            now,
            expires,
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
        use DurableExecutionError::{Ledger, Uncertain};
        let binding =
            RequestBinding::execution(self.owner(request.request_id(), profile), command, profile)
                .map_err(Ledger)?;
        let claim = match self
            .writer
            .reserve_and_claim(&binding, self.now, self.expires)
            .map_err(Ledger)?
        {
            ClaimOutcome::Claimed(claim) => claim,
            ClaimOutcome::Prior(row) => {
                // An interrupted or ambiguous start is never replayed or
                // reported as an accepted or definitively rejected start.
                let start = match row.state() {
                    LedgerState::Dispatched => StartObservation::Accepted,
                    LedgerState::Terminal(_)
                        if row.worker_evidence()
                            != remote_ledger::WorkerEvidence::HistoricalTerminal =>
                    {
                        StartObservation::Accepted
                    }
                    LedgerState::Rejected(reason) => StartObservation::Rejected(reason),
                    _ => return Err(Uncertain),
                };
                return Ok(NodeObservation::Start(start));
            }
        };
        let outcome = self
            .runtime
            .dispatch(request)
            .map_err(|_| DurableExecutionError::Runtime)
            .and_then(|observation| {
                NodeReply::encode_for(request, &observation)
                    .map_err(DurableExecutionError::Wire)?;
                Ok(observation)
            });
        let evidence = match outcome {
            Ok(NodeObservation::Start(StartObservation::Accepted)) => DispatchEvidence::Confirmed,
            Ok(NodeObservation::Start(StartObservation::Rejected(reason))) => {
                DispatchEvidence::Rejected(reason)
            }
            _ => DispatchEvidence::Uncertain,
        };
        self.writer
            .record_dispatch(claim, evidence, self.now)
            .map_err(Ledger)?;
        // Preserve a typed readiness receipt when the runtime supplied it.
        // A later duplicate cannot reconstruct that receipt from Uncertain.
        outcome.map_err(|_| Uncertain)
    }

    fn followup(
        &mut self,
        request: &LegacyRequest,
        profile: Option<ProfileBinding>,
        cancel: bool,
    ) -> Result<NodeObservation, DurableExecutionError> {
        use DurableExecutionError::{Ledger, Wire};
        let prior = self
            .writer
            .get(request.request_id())
            .map_err(Ledger)?
            .ok_or(Ledger(LedgerError::UnknownRequest))?;
        let binding = prior.binding();
        if binding.owner() != &self.owner(request.request_id(), profile)
            || binding.profile() != profile
            || binding.become_requested()
            || binding.context_requested()
        {
            return Err(Ledger(LedgerError::BindingMismatch));
        }
        match prior.state() {
            LedgerState::Terminal(state) if cancel => {
                return Ok(NodeObservation::Cancel(CancelObservation::Terminal(state)));
            }
            LedgerState::Dispatched
            | LedgerState::Dispatching
            | LedgerState::Uncertain
            | LedgerState::Terminal(_) => {}
            _ => return Err(Ledger(LedgerError::InvalidTransition)),
        }
        if cancel && prior.cancel_requested() {
            return Ok(NodeObservation::Cancel(CancelObservation::Requested));
        }
        let observation = self
            .runtime
            .dispatch(request)
            .map_err(|_| DurableExecutionError::Runtime)?;
        let frame = NodeReply::encode_for(request, &observation).map_err(Wire)?;
        let reply = NodeReply::decode_for(request, &frame).map_err(Wire)?;
        let stored = self
            .writer
            .reconcile_local(binding, &reply, self.now)
            .map_err(Ledger)?;
        match (cancel, stored.state(), stored.worker_evidence()) {
            (true, LedgerState::Terminal(state), _) => {
                Ok(NodeObservation::Cancel(CancelObservation::Terminal(state)))
            }
            // Reconciliation can add late exit evidence while retaining the
            // tombstone. The committed availability governs the wire reply.
            (false, LedgerState::Terminal(state), WorkerEvidence::TerminalExpired) => {
                Ok(NodeObservation::Result(ResultObservation::Expired {
                    state,
                }))
            }
            _ => Ok(observation),
        }
    }
}

impl<B: LegacyExecutionBackend> LegacyExecutionBackend for DurableExecutionBackend<'_, B> {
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
