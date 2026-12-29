//! One legacy execution exchange on a trusted authenticated channel.
//! The transport has no fallback, retry loop or credential source.
#![forbid(unsafe_code)]

use remote_auth::{AuthenticatedNodeCall, RequestKind};
use remote_ledger::{LedgerError, LedgerState, RequestSnapshot, WriterSession};
use remote_protocol::{
    LegacyCursor, LegacyOperation, LegacyRequest, MAX_LEGACY_REPLY_BYTES, NodeReply, RequestId,
};
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

// The Python sender's execution limit is smaller than the receiver's
// generic maximum. Both ordinary and profiled RPCs have a 15 s ceiling.
const REQUEST_LIMIT: usize = 8192;
const RPC_LIMIT: Duration = Duration::from_secs(15);

/// Trusted installation adapter, never an RPC argument. Authenticate the
/// actual pinned peer, recheck the current enrollment and principal through
/// remote-auth, then use that same channel for one forced-command exchange.
/// Enforce the absolute deadline on every blocking operation, including
/// handshake, reads, writes and exit. Bound/drain stderr separately, never
/// merge it into stdout. On drop abort and reap unfinished local resources.
/// Closing local I/O says nothing about a remote operation's outcome.
pub trait LegacyChannel: Read + Write {
    fn authenticate(&mut self, deadline: Instant) -> io::Result<AuthenticatedNodeCall>;
    /// Send EOF on stdin, leaving stdout readable.
    fn close_input(&mut self) -> io::Result<()>;
    /// Succeed only for clean completion with zero transport exit status.
    fn finish(self) -> io::Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Followup {
    Result(LegacyCursor),
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExchangeError {
    Ledger(LedgerError),
    Unsupported,
    Peer,
    DeadlineBeforeSend,
    /// A write may have reached the peer. Includes timeout, oversized or
    /// malformed frames, identity mismatch and unsuccessful channel exit.
    Uncertain,
}

/// Load only public metadata from the writer. Release its borrow before
/// waiting for the channel so another task can reconcile or cancel.
pub struct PendingFollowup {
    ledger_id: RequestId,
    prior: RequestSnapshot,
    request: LegacyRequest,
}

impl PendingFollowup {
    pub fn load(
        writer: &WriterSession,
        id: RequestId,
        op: Followup,
    ) -> Result<Self, ExchangeError> {
        let prior = writer
            .get(id)
            .map_err(ExchangeError::Ledger)?
            .ok_or(ExchangeError::Ledger(LedgerError::UnknownRequest))?;
        let binding = prior.binding();
        if binding.become_requested()
            || binding.context_requested()
            || !matches!(
                binding.owner().kind(),
                RequestKind::OrdinaryExecution | RequestKind::ProfiledExecution
            )
            || !matches!(
                prior.state(),
                LedgerState::Dispatching
                    | LedgerState::Dispatched
                    | LedgerState::Uncertain
                    | LedgerState::Terminal(_)
            )
            || (op == Followup::Cancel && matches!(prior.state(), LedgerState::Terminal(_)))
        {
            return Err(ExchangeError::Unsupported);
        }
        let operation = match (op, binding.profile()) {
            (Followup::Result(cursor), None) => LegacyOperation::Result { cursor },
            (Followup::Cancel, None) => LegacyOperation::Cancel,
            (Followup::Result(cursor), Some(binding)) => {
                LegacyOperation::ResultProfile { cursor, binding }
            }
            (Followup::Cancel, Some(binding)) => LegacyOperation::CancelProfile { binding },
        };
        let request = LegacyRequest::new(binding.owner().node().clone(), id, operation);
        Ok(Self {
            ledger_id: writer.ledger_id(),
            prior,
            request,
        })
    }

    pub fn exchange(
        self,
        channel: impl LegacyChannel,
        deadline: Instant,
    ) -> Result<ReceivedFollowup, ExchangeError> {
        self.exchange_on_route(channel, deadline, None)
    }

    fn exchange_on_route(
        self,
        mut channel: impl LegacyChannel,
        deadline: Instant,
        route: Option<&remote_auth::NodeRoute>,
    ) -> Result<ReceivedFollowup, ExchangeError> {
        let now = Instant::now();
        let deadline = deadline.min(now + RPC_LIMIT);
        if deadline <= now {
            return Err(ExchangeError::DeadlineBeforeSend);
        }
        let frame = self
            .request
            .encode()
            .map_err(|_| ExchangeError::Unsupported)?;
        if frame.len() > REQUEST_LIMIT {
            return Err(ExchangeError::Unsupported);
        }
        let call = channel.authenticate(deadline).map_err(|_| {
            if Instant::now() >= deadline {
                ExchangeError::DeadlineBeforeSend
            } else {
                ExchangeError::Peer
            }
        })?;
        if route.is_some_and(|route| call.route() != route) {
            return Err(ExchangeError::Peer);
        }
        self.prior
            .binding()
            .owner()
            .verify_followup(&call, self.request.request_id())
            .map_err(|_| ExchangeError::Peer)?;
        if Instant::now() >= deadline {
            return Err(ExchangeError::DeadlineBeforeSend);
        }

        let reply = transmit(channel, &self.request, &frame, deadline)?;
        Ok(ReceivedFollowup {
            ledger_id: self.ledger_id,
            prior: self.prior,
            call,
            reply,
        })
    }
}

fn transmit(
    mut channel: impl LegacyChannel,
    request: &LegacyRequest,
    frame: &[u8],
    deadline: Instant,
) -> Result<NodeReply, ExchangeError> {
    // One compact JSON body followed by EOF. No newline or SSH command
    // interpolation. A valid prefix cannot hide an oversized suffix.
    let uncertain = |_: io::Error| ExchangeError::Uncertain;
    channel.write_all(frame).map_err(uncertain)?;
    channel.flush().map_err(uncertain)?;
    channel.close_input().map_err(uncertain)?;
    let mut raw = Vec::new();
    (&mut channel)
        .take(MAX_LEGACY_REPLY_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(uncertain)?;
    if raw.len() > MAX_LEGACY_REPLY_BYTES || Instant::now() >= deadline {
        return Err(ExchangeError::Uncertain);
    }
    channel.finish().map_err(uncertain)?;
    if Instant::now() >= deadline {
        return Err(ExchangeError::Uncertain);
    }
    let reply = NodeReply::decode_for(request, &raw).map_err(|_| ExchangeError::Uncertain)?;
    Ok(reply)
}

mod submit;
pub mod watchtower;
pub use submit::{
    AuthenticatedSubmit, ClaimedSubmit, PendingSubmit, StartOutcome, SubmitCompletion,
};

/// A correlated reply is released only after the writer checks the current
/// binding and commits (or recognizes an unchanged observation).
pub struct ReceivedFollowup {
    ledger_id: RequestId,
    prior: RequestSnapshot,
    call: AuthenticatedNodeCall,
    reply: NodeReply,
}

impl ReceivedFollowup {
    pub fn reconcile(
        self,
        writer: &mut WriterSession,
        now: i64,
    ) -> Result<(RequestSnapshot, NodeReply), LedgerError> {
        if writer.ledger_id() != self.ledger_id {
            return Err(LedgerError::WrongLedger);
        }
        let id = self.reply.identity().request_id();
        let current = writer.get(id)?.ok_or(LedgerError::UnknownRequest)?;
        if current.binding() != self.prior.binding()
            || current.created_at() != self.prior.created_at()
            || current.expires_at() != self.prior.expires_at()
        {
            return Err(LedgerError::BindingMismatch);
        }
        let snapshot = writer.reconcile_worker(&self.call, id, &self.reply, now)?;
        Ok((snapshot, self.reply))
    }
}

#[cfg(unix)]
mod openssh;
#[cfg(unix)]
pub use openssh::OpenSshPlan;

#[cfg(target_os = "linux")]
pub use openssh::SshCancel;

#[cfg(target_os = "linux")]
mod receiver;
#[cfg(target_os = "linux")]
pub use receiver::{
    DurableExecutionBackend, DurableExecutionError, ExecutionReceiver, LegacyExecutionBackend,
    LinuxCanaryBackend, ReceiveError, relay_broker,
};
