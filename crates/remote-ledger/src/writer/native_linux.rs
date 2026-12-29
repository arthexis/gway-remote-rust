//! Trusted node-local bridge for an already authorized direct child.
use super::*;
use remote_protocol::OutputChunk;
use remote_runtime::linux::{
    Cancel, CapturedOutput, CgroupRoot, CgroupTree, ObservedExit, ProcessHandle, ProcessIdentity,
    StopRequest, SupervisedChild, SupervisedTree, TreeResourceEvidence,
};
use std::{process::Command, time::Instant};
mod output;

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

enum TreeLaunch {
    Legacy { retained: bool },
    Profiled(remote_protocol::ProfileBinding),
}

pub struct LinuxExecution {
    child: Running,
    claim: DispatchClaim,
}

enum Running {
    Direct(SupervisedChild),
    Tree(SupervisedTree),
}

pub struct CompletedLinuxExecution {
    claim: DispatchClaim,
    identity: ProcessIdentity,
    exit: ObservedExit,
    capture: Option<CapturedOutput>,
    resources: Option<TreeResourceEvidence>,
}

pub enum LinuxRecovery {
    Active(ProcessHandle),
    ActiveTree(CgroupTree),
    TreeExited {
        state: TerminalState,
        evidence: ObservedExit,
    },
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
            Self::Exited(exit) => Some(exit_receipt(exit_state(*exit, false), *exit)),
            Self::TreeExited { state, evidence } => Some(exit_receipt(*state, *evidence)),
            Self::Expired { state, .. } => Some(ResultObservation::Expired { state: *state }),
            _ => None,
        }
    }
}

/// Recovery and admission for the dedicated single-slot contained receiver.
pub enum LinuxTreeSlot {
    Empty,
    Blocked,
    Active {
        id: RequestId,
        group: CgroupTree,
        expires_at: i64,
        cancel_requested: bool,
    },
}

impl WriterSession {
    /// Check the dedicated Linux node store before admitting a new child.
    /// A status receipt can expire while a task still occupies the slot.
    /// Missing identity or inability to revalidate it keeps admission closed.
    pub fn linux_slot_occupied(&self) -> Result<bool, LedgerError> {
        let mut statement = self.linux_slot_candidates()?;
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

    /// Only a verified empty group releases the slot. An unresolved identity
    /// still closes admission, even if another known group can be supervised.
    pub fn linux_tree_slot(&self, root: &CgroupRoot) -> Result<LinuxTreeSlot, LedgerError> {
        self.linux_tree_slot_excluding(root, None)
    }

    fn linux_tree_slot_excluding(
        &self,
        root: &CgroupRoot,
        claim: Option<RequestId>,
    ) -> Result<LinuxTreeSlot, LedgerError> {
        let mut statement = self.linux_slot_candidates()?;
        let mut rows = statement.query([]).map_err(storage)?;
        let mut slot = LinuxTreeSlot::Empty;
        while let Some(row) = rows.next().map_err(storage)? {
            let id = row
                .get::<_, String>(0)
                .map_err(storage)?
                .parse()
                .map_err(|_| LedgerError::InvalidSchema)?;
            if claim == Some(id) {
                continue;
            }
            let raw = row.get::<_, Option<String>>(1).map_err(storage)?;
            let tree = raw
                .as_deref()
                .map(|raw| decode_identity(raw, id))
                .transpose()?
                .and_then(ProcessIdentity::tree);
            if let Some(group) = tree.and_then(|tree| root.reopen(tree, id).ok()) {
                match group.populated() {
                    Ok(false) => continue,
                    Ok(true) => {
                        if matches!(slot, LinuxTreeSlot::Active { .. }) {
                            return Err(LedgerError::InvalidTransition);
                        }
                        slot = LinuxTreeSlot::Active {
                            id,
                            group,
                            expires_at: row.get(2).map_err(storage)?,
                            cancel_requested: row.get(3).map_err(storage)?,
                        };
                        continue;
                    }
                    Err(_) => {}
                }
            }
            if matches!(slot, LinuxTreeSlot::Empty) {
                slot = LinuxTreeSlot::Blocked;
            }
        }
        Ok(slot)
    }

    fn linux_slot_candidates(&self) -> Result<rusqlite::Statement<'_>, LedgerError> {
        let db = &self.ledger.db;
        db.prepare(
            "SELECT c.request_id,p.identity_json,c.expires_at,c.cancel_requested FROM request_current c
             LEFT JOIN linux_process_evidence p ON p.request_id=c.request_id AND p.identity_json IS NOT NULL
             WHERE (c.state IN ('dispatching','dispatched','uncertain') OR p.identity_json IS NOT NULL)
               AND NOT EXISTS (SELECT 1 FROM linux_process_evidence e
                               WHERE e.request_id=c.request_id AND e.identity_json IS NULL)"
        ).map_err(storage)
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
        self.record_linux_identity(&claim, child.identity(), now)?;
        Ok(LinuxExecution {
            child: Running::Direct(child),
            claim,
        })
    }

    /// Consume a node claim and place its gated helper in a fresh cgroup.
    /// The command is released only after its group identity commits and
    /// the real clock still precedes the durable Unix-microsecond deadline.
    pub fn launch_linux_tree(
        &mut self,
        claim: DispatchClaim,
        root: &CgroupRoot,
        command: &Command,
        account: (u32, u32),
        now: i64,
    ) -> Result<LinuxExecution, LinuxRuntimeError> {
        self.launch_linux_tree_inner(
            claim,
            root,
            command,
            account,
            now,
            TreeLaunch::Legacy { retained: false },
        )
    }

    pub fn launch_linux_tree_retained(
        &mut self,
        claim: DispatchClaim,
        root: &CgroupRoot,
        command: &Command,
        account: (u32, u32),
        now: i64,
    ) -> Result<LinuxExecution, LinuxRuntimeError> {
        if !self.supports_linux_output() {
            return Err(LedgerError::InvalidSchema.into());
        }
        self.launch_linux_tree_inner(
            claim,
            root,
            command,
            account,
            now,
            TreeLaunch::Legacy { retained: true },
        )
    }

    /// Laboratory profile launcher for an already admitted durable claim.
    /// The broker does not select this path until deployment admission is reviewed.
    pub fn launch_linux_tree_profiled(
        &mut self,
        claim: DispatchClaim,
        root: &CgroupRoot,
        command: &Command,
        account: (u32, u32),
        now: i64,
    ) -> Result<LinuxExecution, LinuxRuntimeError> {
        let profile = claim
            .binding
            .profile()
            .ok_or(LedgerError::BindingMismatch)?;
        self.launch_linux_tree_inner(
            claim,
            root,
            command,
            account,
            now,
            TreeLaunch::Profiled(profile),
        )
    }

    fn launch_linux_tree_inner(
        &mut self,
        claim: DispatchClaim,
        root: &CgroupRoot,
        command: &Command,
        account: (u32, u32),
        now: i64,
        launch: TreeLaunch,
    ) -> Result<LinuxExecution, LinuxRuntimeError> {
        let row = bound_row(&self.ledger.db, self.ledger.identity, &claim)?;
        if row.state != LedgerState::Dispatching || now < row.created_at || now >= row.expires_at {
            return Err(LedgerError::InvalidTransition.into());
        }
        if matches!(launch, TreeLaunch::Legacy { .. }) && claim.binding.profile().is_some() {
            return Err(LedgerError::BindingMismatch.into());
        }
        let id = claim.binding.owner.request_id();
        if let TreeLaunch::Profiled(profile) = launch {
            let slot = self.linux_tree_slot_excluding(root, Some(id))?;
            let blocked = !matches!(slot, LinuxTreeSlot::Empty);
            let insufficient = !blocked
                && matches!(
                    root.verify_profile_headroom(profile),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
                );
            if blocked || insufficient {
                self.record_dispatch(
                    claim,
                    DispatchEvidence::Rejected(
                        remote_protocol::StartRejection::CapacityOrAdmission,
                    ),
                    now,
                )?;
                return Err(LedgerError::Capacity.into());
            }
        }
        let stage = match launch {
            TreeLaunch::Profiled(profile) => {
                root.stage_profiled(id, command, account.0, account.1, profile)
            }
            TreeLaunch::Legacy { retained: true } => {
                root.stage_captured(id, command, account.0, account.1)
            }
            TreeLaunch::Legacy { retained: false } => root.stage(id, command, account.0, account.1),
        };
        let staged = match stage {
            Ok(staged) => staged,
            Err(_) => {
                self.record_dispatch(claim, DispatchEvidence::Uncertain, now)?;
                return Err(LinuxRuntimeError::Process);
            }
        };
        self.record_linux_identity(&claim, staged.identity(), now)?;
        let child = staged
            .release(row.expires_at)
            .map_err(|_| LinuxRuntimeError::Process)?;
        Ok(LinuxExecution {
            child: Running::Tree(child),
            claim,
        })
    }

    fn record_linux_identity(
        &mut self,
        claim: &DispatchClaim,
        identity: ProcessIdentity,
        now: i64,
    ) -> Result<(), LedgerError> {
        let tx = self
            .ledger
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut row = bound_row(&tx, self.ledger.identity, claim)?;
        transition(&tx, &mut row, LedgerState::Dispatched, now)?;
        tx.execute(
            "INSERT INTO linux_process_evidence(request_id,event_no,identity_json)
             SELECT request_id,event_no,?2 FROM request_current WHERE request_id=?1",
            params![
                identity.request_id().to_string(),
                serde_json::to_string(&identity).map_err(storage)?
            ],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)
    }

    /// Call under the node writer lease after the old supervisor is gone.
    /// Reattachment does not recover the old parent's wait status.
    pub fn recover_linux(
        &mut self,
        id: RequestId,
        now: i64,
    ) -> Result<LinuxRecovery, LinuxRuntimeError> {
        self.recover_linux_inner(id, now, None)
    }

    /// Recover a tree by its protected cgroup identity, even if the leader
    /// has exited. An overdue verified group is stopped before returning.
    pub fn recover_linux_tree(
        &mut self,
        root: &CgroupRoot,
        id: RequestId,
        now: i64,
    ) -> Result<LinuxRecovery, LinuxRuntimeError> {
        self.recover_linux_inner(id, now, Some(root))
    }

    fn recover_linux_inner(
        &mut self,
        id: RequestId,
        now: i64,
        root: Option<&CgroupRoot>,
    ) -> Result<LinuxRecovery, LinuxRuntimeError> {
        let tx = self
            .ledger
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut row = lookup(&tx, id)?.ok_or(LedgerError::UnknownRequest)?;
        let identity = stored_identity(&tx, id)?;
        let tree = identity.and_then(ProcessIdentity::tree);
        let exit = stored_exit(&tx, id)?;
        if let Some(exit) = exit
            && (row.state != LedgerState::Terminal(exit_state(exit, tree.is_some()))
                || row.legacy_exit_code != exit.code)
        {
            return Err(LedgerError::InvalidSchema.into());
        }
        if exit.is_none()
            && let Some(tree) = tree
            && let Some(root) = root
        {
            // Losing the path or its identity is uncertainty. Never signal
            // an alternate group or fall back to a bare PID.
            if let Ok(group) = root.reopen(tree, id)
                && let Ok(true) = group.populated()
            {
                if now >= row.expires_at {
                    group.kill().map_err(|_| LinuxRuntimeError::Process)?;
                }
                if row.worker_evidence != WorkerEvidence::TerminalExpired {
                    return Ok(LinuxRecovery::ActiveTree(group));
                }
            }
        }
        if row.worker_evidence == WorkerEvidence::TerminalExpired
            && let LedgerState::Terminal(state) = row.state
            && (exit.is_some() || identity.is_some())
        {
            return Ok(LinuxRecovery::Expired {
                state,
                evidence: exit,
            });
        }
        if let Some(exit) = exit {
            return Ok(if tree.is_some() {
                LinuxRecovery::TreeExited {
                    state: exit_state(exit, true),
                    evidence: exit,
                }
            } else {
                LinuxRecovery::Exited(exit)
            });
        }
        if !matches!(
            row.state,
            LedgerState::Dispatching | LedgerState::Dispatched | LedgerState::Uncertain
        ) || (tree.is_none() && row.worker_evidence != WorkerEvidence::None)
        {
            return Err(LedgerError::InvalidTransition.into());
        }
        if let Some(identity) = identity
            && let Ok(Some(handle)) = identity.reattach(id)
        {
            return Ok(LinuxRecovery::Active(handle));
        }
        // A cancelled dispatch or one with durable progress keeps that
        // evidence. The schema reserves Uncertain for attempts without
        // worker evidence or cancellation intent. The outcome is still
        // uncertain on the wire when no original wait status survived.
        if row.state != LedgerState::Uncertain
            && row.worker_evidence == WorkerEvidence::None
            && !row.cancel_requested
        {
            transition(&tx, &mut row, LedgerState::Uncertain, now)?;
        }
        tx.commit().map_err(storage)?;
        Ok(LinuxRecovery::Uncertain)
    }
}

impl LinuxExecution {
    pub fn identity(&self) -> ProcessIdentity {
        match &self.child {
            Running::Direct(child) => child.identity(),
            Running::Tree(child) => child.identity(),
        }
    }

    /// Wait outside the writer borrow. A lost completion leaves the
    /// durable claim consumed. No outcome can be synthesized after loss.
    pub fn wait(
        self,
        deadline: Instant,
        cancel: &Cancel,
    ) -> Result<CompletedLinuxExecution, LinuxRuntimeError> {
        let identity = self.identity();
        let (exit, capture, resources) = match self.child {
            Running::Direct(child) => child.wait(deadline, cancel).map(|exit| (exit, None, None)),
            Running::Tree(child) => child.wait_with_resources(deadline, cancel),
        }
        .map_err(|_| LinuxRuntimeError::Process)?;
        Ok(CompletedLinuxExecution {
            claim: self.claim,
            identity,
            exit,
            capture,
            resources,
        })
    }
}

impl CompletedLinuxExecution {
    /// Observed group counters are independent of leader exit status.
    pub fn resource_evidence(&self) -> Option<TreeResourceEvidence> {
        self.resources
    }

    /// Return the legacy observation only after committing the native
    /// evidence and correlated terminal event together.
    pub fn persist(
        self,
        writer: &mut WriterSession,
        now: i64,
    ) -> Result<ResultObservation, LinuxRuntimeError> {
        self.persist_inner(writer, now, false, None)
    }

    pub fn persist_retained(
        self,
        writer: &mut WriterSession,
        now: i64,
    ) -> Result<ResultObservation, LinuxRuntimeError> {
        if !writer.supports_linux_output() {
            return Err(LedgerError::InvalidSchema.into());
        }
        let capture = writer
            .expire_linux_output(now)
            .ok()
            .and(self.capture.as_ref());
        let result = self.persist_inner(writer, now, true, capture);
        if capture.is_some()
            && matches!(
                result,
                Err(LinuxRuntimeError::Ledger(
                    LedgerError::Storage | LedgerError::Capacity
                ))
            )
        {
            // Retry only the observation transaction, never the process.
            return self.persist_inner(writer, now, true, None);
        }
        result
    }

    fn persist_inner(
        &self,
        writer: &mut WriterSession,
        now: i64,
        retained: bool,
        capture: Option<&CapturedOutput>,
    ) -> Result<ResultObservation, LinuxRuntimeError> {
        let budget = writer.ledger.byte_budget;
        let tx = writer
            .ledger
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut row = bound_row(&tx, writer.ledger.identity, &self.claim)?;
        let id = self.claim.binding.owner.request_id();
        let state = exit_state(self.exit, self.identity.tree().is_some());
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
        let capture = match capture {
            Some(capture) if !expired && output::eligible(&tx, capture, budget)? => Some(capture),
            _ => None,
        };
        let result_expired = expired || (retained && capture.is_none());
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
                    worker_evidence: if result_expired {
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
        if writer.ledger.native_resources
            && let Some(resources) = self.resources
        {
            tx.execute(
                "INSERT INTO linux_resource_evidence(request_id,event_no,oom_kills,task_limit_hits)
                 SELECT request_id,event_no,?2,?3 FROM request_current WHERE request_id=?1",
                params![
                    id.to_string(),
                    i64::try_from(resources.oom_kills).map_err(storage)?,
                    i64::try_from(resources.task_limit_hits).map_err(storage)?,
                ],
            )
            .map_err(storage)?;
        }
        if let Some(capture) = capture {
            output::store_output(&tx, id, capture, now)?;
        }
        tx.commit().map_err(storage)?;
        Ok(if result_expired {
            ResultObservation::Expired { state }
        } else {
            exit_receipt(state, self.exit)
        })
    }
}

fn exit_receipt(state: TerminalState, exit: ObservedExit) -> ResultObservation {
    ResultObservation::Terminal {
        state,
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

fn exit_state(exit: ObservedExit, tree: bool) -> TerminalState {
    if tree {
        match exit.stop_requested {
            Some(StopRequest::Cancellation) => return TerminalState::Cancelled,
            Some(StopRequest::Deadline) => return TerminalState::TimedOut,
            None => {}
        }
    }
    match (exit.code, exit.signal, exit.stop_requested) {
        (Some(0), None, _) => TerminalState::Succeeded,
        (None, Some(9), Some(StopRequest::Cancellation)) => TerminalState::Cancelled,
        (None, Some(9), Some(StopRequest::Deadline)) => TerminalState::TimedOut,
        _ => TerminalState::Failed,
    }
}
