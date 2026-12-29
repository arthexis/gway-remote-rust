//! Trusted node-local bridge for an already authorized direct child.
use super::*;
use remote_protocol::OutputChunk;
use remote_runtime::linux::{
    Cancel, ObservedExit, ProcessHandle, ProcessIdentity, StopRequest, SupervisedChild,
};
use std::{process::Command, time::Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinuxRuntimeError {
    Ledger(LedgerError),
    Process,
}
impl From<LedgerError> for LinuxRuntimeError {
    fn from(error: LedgerError) -> Self {
        Self::Ledger(error)
    }
}

pub struct LinuxExecution {
    child: SupervisedChild,
    claim: DispatchClaim,
}

pub struct CompletedLinuxExecution {
    claim: DispatchClaim,
    identity: ProcessIdentity,
    exit: ObservedExit,
}

pub enum LinuxRecovery {
    Active(ProcessHandle),
    Exited(ObservedExit),
    Expired {
        state: TerminalState,
        evidence: Option<ObservedExit>,
    },
    Uncertain,
}

impl LinuxRecovery {
    /// Correlated status for the request ID passed to recover_linux.
    pub fn receipt(&self) -> Option<ResultObservation> {
        match self {
            Self::Exited(exit) => Some(exit_receipt(*exit)),
            Self::Expired { state, .. } => Some(ResultObservation::Expired { state: *state }),
            _ => None,
        }
    }
}

impl WriterSession {
    /// Check the dedicated Linux node store before admitting a new child.
    /// A status receipt can expire while a task still occupies the slot.
    /// Missing identity or inability to revalidate it keeps admission closed.
    pub fn linux_slot_occupied(&self) -> Result<bool, LedgerError> {
        let db = &self.ledger.db;
        let mut statement = db.prepare(
            "SELECT c.request_id,p.identity_json FROM request_current c
             LEFT JOIN linux_process_evidence p ON p.request_id=c.request_id AND p.identity_json IS NOT NULL
             WHERE (c.state IN ('dispatching','dispatched','uncertain') OR p.identity_json IS NOT NULL)
               AND NOT EXISTS (SELECT 1 FROM linux_process_evidence e
                               WHERE e.request_id=c.request_id AND e.identity_json IS NULL)"
        ).map_err(storage)?;
        let mut rows = statement.query([]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            let id: RequestId = row
                .get::<_, String>(0)
                .map_err(storage)?
                .parse()
                .map_err(|_| LedgerError::InvalidSchema)?;
            let Some(raw) = row.get::<_, Option<String>>(1).map_err(storage)? else {
                return Ok(true);
            };
            let identity = decode_identity(&raw, id)?;
            if !matches!(identity.reattach(id), Ok(None)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Consume the existing node-side claim. Call only with a prepared,
    /// authorized direct command corresponding to that claim. The caller
    /// owns containment and stream routing. Failure never renews a claim.
    pub fn launch_linux(
        &mut self,
        claim: DispatchClaim,
        command: &mut Command,
        now: i64,
    ) -> Result<LinuxExecution, LinuxRuntimeError> {
        let row = bound_row(&self.ledger.db, self.ledger.identity, &claim)?;
        if row.state != LedgerState::Dispatching || now < row.created_at || now >= row.expires_at {
            return Err(LedgerError::InvalidTransition.into());
        }
        let id = claim.binding.owner.request_id();
        let child = match SupervisedChild::spawn(id, command) {
            Ok(child) => child,
            Err(_) => {
                self.record_dispatch(claim, DispatchEvidence::Uncertain, now)?;
                return Err(LinuxRuntimeError::Process);
            }
        };
        let identity = serde_json::to_string(&child.identity()).map_err(storage)?;
        let tx = self
            .ledger
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut row = bound_row(&tx, self.ledger.identity, &claim)?;
        transition(&tx, &mut row, LedgerState::Dispatched, now)?;
        tx.execute(
            "INSERT INTO linux_process_evidence(request_id,event_no,identity_json)
             SELECT request_id,event_no,?2 FROM request_current WHERE request_id=?1",
            params![id.to_string(), identity],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)?;
        Ok(LinuxExecution { child, claim })
    }

    /// Call under the node writer lease after the old supervisor is gone.
    /// Reattachment does not recover the old parent's wait status.
    pub fn recover_linux(
        &mut self,
        id: RequestId,
        now: i64,
    ) -> Result<LinuxRecovery, LinuxRuntimeError> {
        let tx = self
            .ledger
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut row = lookup(&tx, id)?.ok_or(LedgerError::UnknownRequest)?;
        let exit = stored_exit(&tx, id)?;
        if let Some(exit) = exit
            && (row.state != LedgerState::Terminal(exit_state(exit))
                || row.legacy_exit_code != exit.code)
        {
            return Err(LedgerError::InvalidSchema.into());
        }
        if row.worker_evidence == WorkerEvidence::TerminalExpired
            && let LedgerState::Terminal(state) = row.state
            && (exit.is_some() || stored_identity(&tx, id)?.is_some())
        {
            return Ok(LinuxRecovery::Expired {
                state,
                evidence: exit,
            });
        }
        if let Some(exit) = exit {
            return Ok(LinuxRecovery::Exited(exit));
        }
        if !matches!(
            row.state,
            LedgerState::Dispatching | LedgerState::Dispatched | LedgerState::Uncertain
        ) || row.worker_evidence != WorkerEvidence::None
        {
            return Err(LedgerError::InvalidTransition.into());
        }
        if let Some(identity) = stored_identity(&tx, id)?
            && let Ok(Some(handle)) = identity.reattach(id)
        {
            return Ok(LinuxRecovery::Active(handle));
        }
        if row.state != LedgerState::Uncertain {
            transition(&tx, &mut row, LedgerState::Uncertain, now)?;
        }
        tx.commit().map_err(storage)?;
        Ok(LinuxRecovery::Uncertain)
    }
}

impl LinuxExecution {
    pub fn identity(&self) -> ProcessIdentity {
        self.child.identity()
    }

    /// Wait outside the writer borrow. A lost completion leaves the
    /// durable claim consumed. No outcome can be synthesized after loss.
    pub fn wait(
        self,
        deadline: Instant,
        cancel: &Cancel,
    ) -> Result<CompletedLinuxExecution, LinuxRuntimeError> {
        let identity = self.child.identity();
        let exit = self
            .child
            .wait(deadline, cancel)
            .map_err(|_| LinuxRuntimeError::Process)?;
        Ok(CompletedLinuxExecution {
            claim: self.claim,
            identity,
            exit,
        })
    }
}

impl CompletedLinuxExecution {
    /// Return the legacy observation only after committing the native
    /// evidence and correlated terminal event together.
    pub fn persist(
        self,
        writer: &mut WriterSession,
        now: i64,
    ) -> Result<ResultObservation, LinuxRuntimeError> {
        let tx = writer
            .ledger
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut row = bound_row(&tx, writer.ledger.identity, &self.claim)?;
        let id = self.claim.binding.owner.request_id();
        let state = exit_state(self.exit);
        let expired = row.worker_evidence == WorkerEvidence::TerminalExpired;
        let expected_state = if expired {
            row.state == LedgerState::Terminal(state)
                && (row.legacy_exit_code.is_none() || row.legacy_exit_code == self.exit.code)
        } else {
            matches!(row.state, LedgerState::Dispatched | LedgerState::Uncertain)
        };
        if !expected_state || stored_identity(&tx, id)? != Some(self.identity) {
            return Err(LedgerError::InvalidTransition.into());
        }
        let cancel_requested =
            row.cancel_requested || self.exit.stop_requested == Some(StopRequest::Cancellation);
        if !expired
            || row.legacy_exit_code != self.exit.code
            || row.cancel_requested != cancel_requested
        {
            append_event(
                &tx,
                &mut row,
                EventObservation {
                    state: LedgerState::Terminal(state),
                    worker_evidence: if expired {
                        WorkerEvidence::TerminalExpired
                    } else {
                        WorkerEvidence::TerminalResult
                    },
                    cancel_requested,
                    legacy_exit_code: self.exit.code,
                    origin: EventOrigin::Worker,
                },
                now,
            )?;
        }
        let stop = self.exit.stop_requested.map(|request| match request {
            StopRequest::Cancellation => "cancel",
            StopRequest::Deadline => "deadline",
        });
        tx.execute(
            "INSERT INTO linux_process_evidence(request_id,event_no,exit_code,signal,stop_request)
             SELECT request_id,event_no,?2,?3,?4 FROM request_current WHERE request_id=?1",
            params![id.to_string(), self.exit.code, self.exit.signal, stop],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)?;
        Ok(if expired {
            ResultObservation::Expired { state }
        } else {
            exit_receipt(self.exit)
        })
    }
}

fn exit_receipt(exit: ObservedExit) -> ResultObservation {
    ResultObservation::Terminal {
        state: exit_state(exit),
        exit_code: exit.code,
        output: OutputChunk::new(String::new(), String::new(), true, None),
        started_at: None,
        finished_at: None,
    }
}

fn bound_row(
    db: &Connection,
    ledger_id: RequestId,
    claim: &DispatchClaim,
) -> Result<RequestSnapshot, LedgerError> {
    if claim.ledger_id != ledger_id {
        return Err(LedgerError::WrongLedger);
    }
    let row = lookup(db, claim.binding.owner.request_id())?.ok_or(LedgerError::UnknownRequest)?;
    require_binding(&row, &claim.binding)?;
    Ok(row)
}

fn stored_identity(db: &Connection, id: RequestId) -> Result<Option<ProcessIdentity>, LedgerError> {
    let raw:Option<String>=db.query_row("SELECT identity_json FROM linux_process_evidence WHERE request_id=?1 AND identity_json IS NOT NULL",[id.to_string()],|r|r.get(0)).optional().map_err(storage)?;
    raw.map(|raw| decode_identity(&raw, id)).transpose()
}

fn decode_identity(raw: &str, id: RequestId) -> Result<ProcessIdentity, LedgerError> {
    let identity: ProcessIdentity =
        serde_json::from_str(raw).map_err(|_| LedgerError::InvalidSchema)?;
    if identity.request_id() != id {
        return Err(LedgerError::InvalidSchema);
    }
    Ok(identity)
}

fn stored_exit(db: &Connection, id: RequestId) -> Result<Option<ObservedExit>, LedgerError> {
    type WaitRow = (Option<i32>, Option<i32>, Option<String>);
    let row:Option<WaitRow>=db.query_row("SELECT exit_code,signal,stop_request FROM linux_process_evidence WHERE request_id=?1 AND identity_json IS NULL",[id.to_string()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(storage)?;
    row.map(|(code, signal, stop)| {
        let stop_requested = match stop.as_deref() {
            None => None,
            Some("cancel") => Some(StopRequest::Cancellation),
            Some("deadline") => Some(StopRequest::Deadline),
            _ => return Err(LedgerError::InvalidSchema),
        };
        Ok(ObservedExit {
            code,
            signal,
            stop_requested,
        })
    })
    .transpose()
}

fn exit_state(exit: ObservedExit) -> TerminalState {
    match (exit.code, exit.signal, exit.stop_requested) {
        (Some(0), None, _) => TerminalState::Succeeded,
        (None, Some(9), Some(StopRequest::Cancellation)) => TerminalState::Cancelled,
        (None, Some(9), Some(StopRequest::Deadline)) => TerminalState::TimedOut,
        _ => TerminalState::Failed,
    }
}
