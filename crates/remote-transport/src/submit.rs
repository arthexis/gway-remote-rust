//! Initial submit after a durable reservation. Ownership and the private
//! payload are checked before the single dispatch claim can be consumed.
use super::*;
use remote_ledger::{ClaimOutcome, DispatchClaim, DispatchEvidence, RequestBinding};
use remote_protocol::{NodeObservation, ShellCommand, StartObservation};

/// The expected immutable binding comes from the current submission. A
/// retry with the same ID and different payload must fail even if that ID
/// already has a receipt. The stored payload alone supplies the wire bytes.
pub struct PendingSubmit {
    pub(super) binding: RequestBinding,
}

impl PendingSubmit {
    pub fn new(binding: RequestBinding) -> Result<Self, ExchangeError> {
        if binding.become_requested()
            || binding.context_requested()
            || !matches!(
                binding.owner().kind(),
                RequestKind::OrdinaryExecution | RequestKind::ProfiledExecution
            )
        {
            return Err(ExchangeError::Unsupported);
        }
        Ok(Self { binding })
    }

    /// The adapter authenticates the same connection that will carry submit.
    /// This phase does not hold the writer. Concurrent callers may connect,
    /// and only a winner of the subsequent durable claim may write.
    pub fn authenticate<C: LegacyChannel>(
        self,
        mut channel: C,
        deadline: Instant,
    ) -> Result<AuthenticatedSubmit<C>, ExchangeError> {
        let now = Instant::now();
        let deadline = deadline.min(now + RPC_LIMIT);
        if now >= deadline {
            return Err(ExchangeError::DeadlineBeforeSend);
        }
        let call = channel.authenticate(deadline).map_err(|_| {
            if Instant::now() >= deadline {
                ExchangeError::DeadlineBeforeSend
            } else {
                ExchangeError::Peer
            }
        })?;
        self.authenticated(channel, call, deadline)
    }

    pub(super) fn authenticated<C: LegacyChannel>(
        self,
        channel: C,
        call: AuthenticatedNodeCall,
        deadline: Instant,
    ) -> Result<AuthenticatedSubmit<C>, ExchangeError> {
        self.binding
            .owner()
            .verify_followup(&call, self.binding.owner().request_id())
            .map_err(|_| ExchangeError::Peer)?;
        if Instant::now() >= deadline {
            return Err(ExchangeError::DeadlineBeforeSend);
        }
        Ok(AuthenticatedSubmit {
            binding: self.binding,
            call,
            channel,
            deadline,
        })
    }
}

pub struct AuthenticatedSubmit<C> {
    binding: RequestBinding,
    call: AuthenticatedNodeCall,
    channel: C,
    deadline: Instant,
}

pub enum StartOutcome<C> {
    Prior(RequestSnapshot),
    Claimed(ClaimedSubmit<C>),
}

impl<C: LegacyChannel> AuthenticatedSubmit<C> {
    /// Reserve only after peer authentication. A pre-existing claim is never
    /// reopened, even when the previous send or receipt was lost.
    pub fn reserve_then_claim(
        self,
        writer: &mut WriterSession,
        now: i64,
        expires: i64,
    ) -> Result<StartOutcome<C>, ExchangeError> {
        if Instant::now() >= self.deadline {
            return Err(ExchangeError::DeadlineBeforeSend);
        }
        writer
            .reserve(&self.binding, now, expires)
            .map_err(ExchangeError::Ledger)?;
        self.claim(writer, now)
    }

    pub fn claim(
        self,
        writer: &mut WriterSession,
        now: i64,
    ) -> Result<StartOutcome<C>, ExchangeError> {
        let ledger = ExchangeError::Ledger;
        let owner = self.binding.owner();
        let id = owner.request_id();
        let snapshot = writer
            .get(id)
            .map_err(ledger)?
            .ok_or(ledger(LedgerError::UnknownRequest))?;
        if snapshot.binding() != &self.binding {
            return Err(ledger(LedgerError::BindingMismatch));
        }
        if snapshot.state() != LedgerState::Reserved {
            return Ok(StartOutcome::Prior(snapshot));
        }
        if Instant::now() >= self.deadline {
            return Err(ExchangeError::DeadlineBeforeSend);
        }
        let payload = writer.private_payload(&self.call, id).map_err(ledger)?;
        let command = ShellCommand::new(payload.as_str().to_owned())
            .map_err(|_| ExchangeError::Unsupported)?;
        let op = match self.binding.profile() {
            Some(binding) => LegacyOperation::SubmitProfile { command, binding },
            None => LegacyOperation::Submit { command },
        };
        let request = LegacyRequest::new(owner.node().clone(), id, op);
        let frame = request.encode().map_err(|_| ExchangeError::Unsupported)?;
        if frame.len() > REQUEST_LIMIT {
            return Err(ExchangeError::Unsupported);
        }
        if Instant::now() >= self.deadline {
            return Err(ExchangeError::DeadlineBeforeSend);
        }
        match writer.claim(&self.binding, now).map_err(ledger)? {
            ClaimOutcome::Prior(snapshot) => Ok(StartOutcome::Prior(snapshot)),
            ClaimOutcome::Claimed(claim) => Ok(StartOutcome::Claimed(ClaimedSubmit {
                claim,
                gateway_permit: None,
                request,
                frame,
                channel: self.channel,
                deadline: self.deadline,
            })),
        }
    }
}

/// Single-use dispatch. Dropping it leaves the durable claim consumed.
/// Release the writer borrow before calling send.
pub struct ClaimedSubmit<C> {
    pub(crate) gateway_permit: Option<remote_ledger::GatewaySendPermit>,
    claim: DispatchClaim,
    request: LegacyRequest,
    frame: Vec<u8>,
    channel: C,
    deadline: Instant,
}

impl<C: LegacyChannel> ClaimedSubmit<C> {
    pub fn send(self) -> SubmitCompletion {
        let evidence = if Instant::now() >= self.deadline {
            DispatchEvidence::Uncertain
        } else {
            match transmit(self.channel, &self.request, &self.frame, self.deadline)
                .as_ref()
                .map(NodeReply::observation)
            {
                Ok(NodeObservation::Start(StartObservation::Accepted)) => {
                    DispatchEvidence::Confirmed
                }
                Ok(NodeObservation::Start(StartObservation::Rejected(reason))) => {
                    DispatchEvidence::Rejected(*reason)
                }
                _ => DispatchEvidence::Uncertain,
            }
        };
        SubmitCompletion {
            claim: self.claim,
            evidence,
        }
    }
}

/// If storing the observation fails, reconcile the existing claim by ID.
pub struct SubmitCompletion {
    claim: DispatchClaim,
    evidence: DispatchEvidence,
}

impl SubmitCompletion {
    pub fn persist(
        self,
        writer: &mut WriterSession,
        now: i64,
    ) -> Result<RequestSnapshot, LedgerError> {
        writer.record_dispatch(self.claim, self.evidence, now)
    }
}
