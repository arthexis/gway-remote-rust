//! Durable request identity and one-way dispatch claim. This ledger does not
//! execute anything, schedule work or reserve a node. A claimed mutation is
//! never safe to resend solely because an acknowledgement is unavailable.
#![forbid(unsafe_code)]

use remote_auth::{AuthenticatedNodeCall, RequestKind, RequestOwner};
use remote_protocol::{
    ActiveState, CancelObservation, NodeObservation, NodeReply, ProfileBinding, ProfileWireVersion,
    RequestId, ResultObservation, Sha256Digest, ShellCommand, StartRejection, TerminalState,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::{fmt, fs, num::NonZeroU32, path::Path, time::Duration};

mod legacy_import;
pub use legacy_import::{
    LegacyKindEvidence, LegacyProfileRow, LegacyProjectionError, LegacyRequestRow,
    project_legacy_request,
};
mod writer;
pub use writer::{RecoveryDisposition, RecoveryEntry, RecoveryPage, WriterSession};

const APPLICATION_ID: i64 = 0x4757_524c; // GWRL
const SCHEMA_VERSION: i64 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedgerError {
    Storage,
    AlreadyExists,
    InvalidSchema,
    InvalidDeadline,
    UnknownRequest,
    BindingMismatch,
    InvalidTransition,
    WrongLedger,
    WriterBusy,
    Capacity,
}
impl LedgerError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Storage => "ledger_storage",
            Self::AlreadyExists => "ledger_exists",
            Self::InvalidSchema => "ledger_invalid_schema",
            Self::InvalidDeadline => "ledger_invalid_deadline",
            Self::UnknownRequest => "request_not_found",
            Self::BindingMismatch => "request_binding_mismatch",
            Self::InvalidTransition => "invalid_ledger_transition",
            Self::WrongLedger => "wrong_ledger",
            Self::WriterBusy => "ledger_writer_busy",
            Self::Capacity => "ledger_capacity",
        }
    }
}
impl fmt::Display for LedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for LedgerError {}
fn storage<T>(_: T) -> LedgerError {
    LedgerError::Storage
}

/// Immutable owner, payload digest and negotiated execution profile. Digest
/// construction for execution uses the legacy compact JSON tuple, preserving
/// exact command bytes and v2/v3 distinction. No command text is persisted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestBinding {
    owner: RequestOwner,
    payload_digest: Sha256Digest,
    profile: Option<ProfileBinding>,
}
impl RequestBinding {
    /// Only for trusted ledger import/decoded records or a provider-owned
    /// immutable deployment digest. Never accept a digest from public input.
    pub fn from_trusted_digest(
        owner: RequestOwner,
        payload_digest: Sha256Digest,
        profile: Option<ProfileBinding>,
    ) -> Result<Self, LedgerError> {
        if (owner.kind() == RequestKind::ProfiledExecution) != profile.is_some() {
            return Err(LedgerError::BindingMismatch);
        }
        Ok(Self {
            owner,
            payload_digest,
            profile,
        })
    }
    pub fn execution(
        owner: RequestOwner,
        command: &ShellCommand,
        profile: Option<ProfileBinding>,
    ) -> Result<Self, LedgerError> {
        if !matches!(
            (owner.kind(), profile),
            (RequestKind::OrdinaryExecution, None) | (RequestKind::ProfiledExecution, Some(_))
        ) {
            return Err(LedgerError::BindingMismatch);
        }
        let mut tuple = vec![
            serde_json::json!(owner.node().as_str()),
            serde_json::json!(command.as_str()),
            serde_json::json!(owner.principal().to_string()),
            serde_json::json!(owner.host_key().storage_digest().to_string()),
        ];
        if let Some(binding) = profile {
            tuple.extend([
                serde_json::json!(binding.version().number()),
                serde_json::json!(binding.profile().wire_name()),
                serde_json::json!(binding.runtime_seconds()),
            ]);
            if binding.version() == ProfileWireVersion::RuntimeAndMemory {
                tuple.push(serde_json::json!(binding.memory_bytes().get()));
            }
        }
        let canonical = serde_json::to_vec(&tuple).map_err(storage)?;
        let digest = Sha256Digest::from_bytes(Sha256::digest(canonical).into());
        Self::from_trusted_digest(owner, digest, profile)
    }
    pub fn owner(&self) -> &RequestOwner {
        &self.owner
    }
    pub const fn payload_digest(&self) -> Sha256Digest {
        self.payload_digest
    }
    pub const fn profile(&self) -> Option<ProfileBinding> {
        self.profile
    }

    fn storage_profile(&self) -> (Option<u32>, Option<u8>, Option<i64>) {
        match self.profile {
            None => (None, None, None),
            Some(binding) => (
                Some(binding.runtime_seconds()),
                Some(binding.version().number()),
                (binding.version() == ProfileWireVersion::RuntimeAndMemory)
                    .then(|| binding.memory_bytes().get() as i64),
            ),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedgerState {
    Reserved,
    /// A committed one-way claim exists. After process loss its outcome
    /// remains possibly sent; do not re-open it or redispatch.
    Dispatching,
    Dispatched,
    Uncertain,
    ExpiredBeforeDispatch,
    Rejected(StartRejection),
    Terminal(TerminalState),
}
impl LedgerState {
    fn as_storage(self) -> &'static str {
        match self {
            Self::Reserved => "reserved",
            Self::Dispatching => "dispatching",
            Self::Dispatched => "dispatched",
            Self::Uncertain => "uncertain",
            Self::ExpiredBeforeDispatch => "expired_before_dispatch",
            Self::Rejected(StartRejection::CapacityExhausted) => "capacity_exhausted",
            Self::Rejected(StartRejection::CapacityOrAdmission) => "capacity_or_admission",
            Self::Terminal(TerminalState::Succeeded) => "succeeded",
            Self::Terminal(TerminalState::Failed) => "failed",
            Self::Terminal(TerminalState::Cancelled) => "cancelled",
            Self::Terminal(TerminalState::TimedOut) => "timed_out",
            Self::Terminal(TerminalState::Unknown) => "unknown",
        }
    }
    fn from_storage(value: &str) -> Result<Self, LedgerError> {
        Ok(match value {
            "reserved" => Self::Reserved,
            "dispatching" => Self::Dispatching,
            "dispatched" => Self::Dispatched,
            "uncertain" => Self::Uncertain,
            "expired_before_dispatch" => Self::ExpiredBeforeDispatch,
            "capacity_exhausted" => Self::Rejected(StartRejection::CapacityExhausted),
            "capacity_or_admission" => Self::Rejected(StartRejection::CapacityOrAdmission),
            "succeeded" => Self::Terminal(TerminalState::Succeeded),
            "failed" => Self::Terminal(TerminalState::Failed),
            "cancelled" => Self::Terminal(TerminalState::Cancelled),
            "timed_out" => Self::Terminal(TerminalState::TimedOut),
            "unknown" => Self::Terminal(TerminalState::Unknown),
            _ => return Err(LedgerError::InvalidSchema),
        })
    }
}
/// Durable evidence class, not a promise that output remains available.
/// Result content stays with the node; only the observed evidence is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WorkerEvidence {
    None,
    Queued,
    Running,
    /// An imported durable terminal state, without retained worker receipt.
    HistoricalTerminal,
    TerminalStatus,
    TerminalResult,
    TerminalExpired,
}
impl WorkerEvidence {
    fn as_storage(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::HistoricalTerminal => "historical_terminal",
            Self::TerminalStatus => "terminal_status",
            Self::TerminalResult => "terminal_result",
            Self::TerminalExpired => "terminal_expired",
        }
    }
    fn from_storage(value: &str) -> Result<Self, LedgerError> {
        Ok(match value {
            "none" => Self::None,
            "queued" => Self::Queued,
            "running" => Self::Running,
            "historical_terminal" => Self::HistoricalTerminal,
            "terminal_status" => Self::TerminalStatus,
            "terminal_result" => Self::TerminalResult,
            "terminal_expired" => Self::TerminalExpired,
            _ => return Err(LedgerError::InvalidSchema),
        })
    }
    fn consistent(self, state: LedgerState, cancel_requested: bool) -> bool {
        match state {
            LedgerState::Dispatched => self <= Self::Running,
            LedgerState::Terminal(_) => self >= Self::HistoricalTerminal,
            _ => self == Self::None && !cancel_requested,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestSnapshot {
    binding: RequestBinding,
    state: LedgerState,
    worker_evidence: WorkerEvidence,
    cancel_requested: bool,
    created_at: i64,
    expires_at: i64,
    updated_at: i64,
}
impl RequestSnapshot {
    pub fn binding(&self) -> &RequestBinding {
        &self.binding
    }
    pub const fn state(&self) -> LedgerState {
        self.state
    }
    pub const fn worker_evidence(&self) -> WorkerEvidence {
        self.worker_evidence
    }
    pub const fn cancel_requested(&self) -> bool {
        self.cancel_requested
    }
    pub const fn created_at(&self) -> i64 {
        self.created_at
    }
    pub const fn expires_at(&self) -> i64 {
        self.expires_at
    }
    pub const fn updated_at(&self) -> i64 {
        self.updated_at
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReserveOutcome {
    Inserted(RequestSnapshot),
    Prior(RequestSnapshot),
}

/// Non-cloneable proof of winning one atomic dispatch claim, bound to one
/// ledger instance. It is not a transport receipt or a persistent permission.
#[derive(Debug)]
pub struct DispatchClaim {
    ledger_id: RequestId,
    binding: RequestBinding,
}
impl DispatchClaim {
    pub fn binding(&self) -> &RequestBinding {
        &self.binding
    }
}
#[derive(Debug)]
pub enum ClaimOutcome {
    Claimed(DispatchClaim),
    Prior(RequestSnapshot),
}
/// Must come from actual authenticated correlated transport evidence.
/// Absence, timeout, malformed reply and uncertain worker readiness must
/// map to Uncertain, never to Rejected.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DispatchEvidence {
    Confirmed,
    Uncertain,
    Rejected(StartRejection),
}

/// Low-level transactional store for isolated tooling/tests. Serving code
/// must own a WriterSession for the entire dispatch lifetime.
pub struct Ledger {
    db: Connection,
    identity: RequestId,
    record_limit: Option<NonZeroU32>,
}
impl Ledger {
    /// Create only a fresh file at a trusted installation-owned path.
    /// Never initialize, migrate, overwrite or adopt a pre-existing DB.
    pub fn create_new(path: &Path) -> Result<Self, LedgerError> {
        Self::create_bound(path, None)
    }

    fn create_bound(path: &Path, writer_path: Option<&str>) -> Result<Self, LedgerError> {
        protected_parent(path)?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                LedgerError::AlreadyExists
            } else {
                LedgerError::Storage
            }
        })?;
        drop(file);
        let mut db = open_file(path)?;
        let identity = RequestId::generate().map_err(storage)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)
            .map_err(storage)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(storage)?;
        tx.execute_batch(
            "CREATE TABLE ledger_identity (singleton INTEGER PRIMARY KEY CHECK(singleton=1), id TEXT NOT NULL, writer_path TEXT);
             CREATE TABLE requests (
                request_id TEXT PRIMARY KEY NOT NULL,
                principal TEXT NOT NULL,
                node TEXT NOT NULL,
                host_key TEXT NOT NULL,
                kind TEXT NOT NULL CHECK(kind IN ('ordinary','profiled','deployment')),
                payload_digest TEXT NOT NULL,
                state TEXT NOT NULL CHECK(state IN ('reserved','dispatching','dispatched','uncertain',
                    'expired_before_dispatch','capacity_exhausted','capacity_or_admission',
                    'succeeded','failed','cancelled','timed_out','unknown')),
                created_at INTEGER NOT NULL,
                expires_at INTEGER NOT NULL CHECK(expires_at>created_at),
                updated_at INTEGER NOT NULL CHECK(updated_at>=created_at),
                runtime_seconds INTEGER,
                profile_version INTEGER,
                memory_max_bytes INTEGER,
                worker_evidence TEXT NOT NULL CHECK(worker_evidence IN ('none','queued','running',
                    'historical_terminal','terminal_status','terminal_result','terminal_expired')),
                cancel_requested INTEGER NOT NULL CHECK(cancel_requested IN (0,1)),
                CHECK(
                    (kind!='profiled' AND runtime_seconds IS NULL AND profile_version IS NULL AND memory_max_bytes IS NULL)
                    OR (kind='profiled' AND runtime_seconds IS NOT NULL AND runtime_seconds IN (300,900)
                        AND profile_version IS NOT NULL AND
                        ((profile_version=2 AND memory_max_bytes IS NULL)
                         OR (profile_version=3 AND memory_max_bytes IS NOT NULL
                             AND ((runtime_seconds=300 AND memory_max_bytes=536870912)
                               OR (runtime_seconds=900 AND memory_max_bytes=1073741824)))))
                )
             ) STRICT;",
        ).map_err(storage)?;
        tx.execute(
            "INSERT INTO ledger_identity VALUES (1,?1,?2)",
            params![identity.to_string(), writer_path],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)?;
        Ok(Self {
            db,
            identity,
            record_limit: None,
        })
    }

    /// Opens exactly our schema; never creates or migrates an existing DB.
    pub fn open_existing(path: &Path) -> Result<Self, LedgerError> {
        Self::open_bound(path, None)
    }

    fn open_bound(path: &Path, expected_writer_path: Option<&str>) -> Result<Self, LedgerError> {
        let mut db = open_file(path)?;
        let tx = db.transaction().map_err(storage)?;
        let (identity, writer_path) = validate_schema(&tx)?;
        if writer_path.as_deref() != expected_writer_path {
            return Err(LedgerError::WrongLedger);
        }
        // A read transaction ensures the marker, shape and identity come
        // from one snapshot; no schema repair or write on open.
        tx.commit().map_err(storage)?;
        Ok(Self {
            db,
            identity,
            record_limit: None,
        })
    }

    /// Read-only observation. A changed/missing record is not synthesized.
    pub fn get(&self, id: RequestId) -> Result<Option<RequestSnapshot>, LedgerError> {
        lookup(&self.db, id)
    }

    /// The first committed binding wins. Duplicate matching requests return
    /// existing state and original deadline without touching the journal.
    pub fn reserve(
        &mut self,
        binding: &RequestBinding,
        now: i64,
        expires: i64,
    ) -> Result<ReserveOutcome, LedgerError> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if let Some(prior) = lookup(&tx, binding.owner.request_id())? {
            require_binding(&prior, binding)?;
            return Ok(ReserveOutcome::Prior(prior));
        }
        if expires <= now {
            return Err(LedgerError::InvalidDeadline);
        }
        // Admission only for new identities; existing requests and receipts
        // remain usable at capacity. Do not delete dedupe evidence to make room.
        if let Some(limit) = self.record_limit {
            let count: i64 = tx
                .query_row("SELECT count(*) FROM requests", [], |row| row.get(0))
                .map_err(storage)?;
            if count >= i64::from(limit.get()) {
                return Err(LedgerError::Capacity);
            }
        }
        let owner = &binding.owner;
        let (runtime, version, memory) = binding.storage_profile();
        tx.execute(
            "INSERT INTO requests VALUES (?1,?2,?3,?4,?5,?6,'reserved',?7,?8,?7,?9,?10,?11,'none',0)",
            params![
                owner.request_id().to_string(),
                owner.principal().to_string(),
                owner.node().as_str(),
                owner.host_key().storage_digest().to_string(),
                kind_storage(owner.kind()),
                binding.payload_digest.to_string(),
                now,
                expires,
                runtime,
                version,
                memory
            ],
        )
        .map_err(storage)?;
        let snapshot = RequestSnapshot {
            binding: binding.clone(),
            state: LedgerState::Reserved,
            worker_evidence: WorkerEvidence::None,
            cancel_requested: false,
            created_at: now,
            expires_at: expires,
            updated_at: now,
        };
        tx.commit().map_err(storage)?;
        Ok(ReserveOutcome::Inserted(snapshot))
    }

    /// Commit the one-way claim before attempting a mutation. Concurrent
    /// callers cannot both claim. An expired unclaimed request is terminal
    /// pre-dispatch evidence, not a worker failure.
    pub fn claim(
        &mut self,
        binding: &RequestBinding,
        now: i64,
    ) -> Result<ClaimOutcome, LedgerError> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut snapshot =
            lookup(&tx, binding.owner.request_id())?.ok_or(LedgerError::UnknownRequest)?;
        require_binding(&snapshot, binding)?;
        if snapshot.state != LedgerState::Reserved {
            return Ok(ClaimOutcome::Prior(snapshot));
        }
        if now < snapshot.created_at {
            return Err(LedgerError::InvalidDeadline);
        }
        if now >= snapshot.expires_at {
            transition(&tx, &mut snapshot, LedgerState::ExpiredBeforeDispatch, now)?;
            tx.commit().map_err(storage)?;
            return Ok(ClaimOutcome::Prior(snapshot));
        }
        transition(&tx, &mut snapshot, LedgerState::Dispatching, now)?;
        tx.commit().map_err(storage)?;
        Ok(ClaimOutcome::Claimed(DispatchClaim {
            ledger_id: self.identity,
            binding: binding.clone(),
        }))
    }

    /// Consume the claim exactly once. If commit or communication fails, the
    /// previously durable claim still prevents an automatic retry.
    pub fn record_dispatch(
        &mut self,
        claim: DispatchClaim,
        evidence: DispatchEvidence,
        now: i64,
    ) -> Result<RequestSnapshot, LedgerError> {
        if claim.ledger_id != self.identity {
            return Err(LedgerError::WrongLedger);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut snapshot =
            lookup(&tx, claim.binding.owner.request_id())?.ok_or(LedgerError::UnknownRequest)?;
        require_binding(&snapshot, &claim.binding)?;
        if matches!(
            snapshot.state,
            LedgerState::Dispatched | LedgerState::Terminal(_)
        ) {
            // A result/cancel observation may win the race with a delayed
            // dispatch acknowledgement or transport failure. Never demote it.
            return match evidence {
                DispatchEvidence::Confirmed | DispatchEvidence::Uncertain => Ok(snapshot),
                DispatchEvidence::Rejected(_) => Err(LedgerError::InvalidTransition),
            };
        }
        if snapshot.state != LedgerState::Dispatching {
            return Err(LedgerError::InvalidTransition);
        }
        let next = match evidence {
            DispatchEvidence::Confirmed => LedgerState::Dispatched,
            DispatchEvidence::Uncertain => LedgerState::Uncertain,
            DispatchEvidence::Rejected(reason) => {
                if !matches!(
                    (claim.binding.owner.kind(), reason),
                    (
                        RequestKind::OrdinaryExecution,
                        StartRejection::CapacityExhausted
                    ) | (
                        RequestKind::ProfiledExecution,
                        StartRejection::CapacityOrAdmission
                    )
                ) {
                    return Err(LedgerError::InvalidTransition);
                }
                LedgerState::Rejected(reason)
            }
        };
        transition(&tx, &mut snapshot, next, now)?;
        tx.commit().map_err(storage)?;
        Ok(snapshot)
    }

    /// Reconcile a correlated node result or cancellation observation in one
    /// transaction. The transport supplied the authenticated call and decoded
    /// receipt; require the original owner, node key, ID and exact profile.
    /// No transport retry or external effect is performed here.
    pub fn reconcile_worker(
        &mut self,
        call: &AuthenticatedNodeCall,
        request_id: RequestId,
        reply: &NodeReply,
        now: i64,
    ) -> Result<RequestSnapshot, LedgerError> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut snapshot = lookup(&tx, request_id)?.ok_or(LedgerError::UnknownRequest)?;
        let binding = &snapshot.binding;
        binding
            .owner
            .verify_followup(call, request_id)
            .map_err(|_| LedgerError::BindingMismatch)?;
        if !matches!(
            binding.owner.kind(),
            RequestKind::OrdinaryExecution | RequestKind::ProfiledExecution
        ) || reply.identity().request_id() != request_id
            || reply.identity().node() != binding.owner.node()
            || reply.identity().profile() != binding.profile
        {
            return Err(LedgerError::BindingMismatch);
        }
        if !matches!(
            snapshot.state,
            LedgerState::Dispatching
                | LedgerState::Uncertain
                | LedgerState::Dispatched
                | LedgerState::Terminal(_)
        ) {
            // A never-claimed or proven rejected request cannot have a
            // legitimate worker receipt under this immutable binding.
            return Err(LedgerError::InvalidTransition);
        }
        let (next_state, next_evidence, cancel) = match reply.observation() {
            NodeObservation::Start(_) => return Err(LedgerError::InvalidTransition),
            NodeObservation::Result(ResultObservation::Active {
                state, progress, ..
            }) => {
                if matches!(snapshot.state, LedgerState::Terminal(_)) {
                    return Err(LedgerError::InvalidTransition);
                }
                let observed = match state {
                    ActiveState::Queued => WorkerEvidence::Queued,
                    ActiveState::Running => WorkerEvidence::Running,
                };
                (
                    LedgerState::Dispatched,
                    snapshot.worker_evidence.max(observed),
                    snapshot.cancel_requested || progress.is_some_and(|p| p.cancel_requested),
                )
            }
            NodeObservation::Cancel(CancelObservation::Requested) => {
                if matches!(snapshot.state, LedgerState::Terminal(_)) {
                    // A delayed cancel acknowledgement must not reopen a job.
                    return Ok(snapshot);
                }
                (LedgerState::Dispatched, snapshot.worker_evidence, true)
            }
            NodeObservation::Result(ResultObservation::Terminal { state, .. }) => {
                terminal_observation(&snapshot, *state, WorkerEvidence::TerminalResult)?
            }
            NodeObservation::Result(ResultObservation::Expired { state }) => {
                terminal_observation(&snapshot, *state, WorkerEvidence::TerminalExpired)?
            }
            NodeObservation::Cancel(CancelObservation::Terminal(state)) => {
                terminal_observation(&snapshot, *state, WorkerEvidence::TerminalStatus)?
            }
        };
        if next_state == snapshot.state
            && next_evidence == snapshot.worker_evidence
            && cancel == snapshot.cancel_requested
        {
            return Ok(snapshot);
        }
        let stamp = snapshot.updated_at.max(now);
        let changed = tx.execute(
            "UPDATE requests SET state=?1,worker_evidence=?2,cancel_requested=?3,updated_at=?4 WHERE request_id=?5 AND state=?6",
            params![next_state.as_storage(), next_evidence.as_storage(), i64::from(cancel), stamp,
                request_id.to_string(), snapshot.state.as_storage()],
        ).map_err(storage)?;
        if changed != 1 {
            return Err(LedgerError::InvalidTransition);
        }
        snapshot.state = next_state;
        snapshot.worker_evidence = next_evidence;
        snapshot.cancel_requested = cancel;
        snapshot.updated_at = stamp;
        tx.commit().map_err(storage)?;
        Ok(snapshot)
    }
}

fn terminal_observation(
    snapshot: &RequestSnapshot,
    state: TerminalState,
    evidence: WorkerEvidence,
) -> Result<(LedgerState, WorkerEvidence, bool), LedgerError> {
    if let LedgerState::Terminal(prior) = snapshot.state
        && prior != state
    {
        return Err(LedgerError::InvalidTransition);
    }
    // An expired tombstone cannot be reopened by an out-of-order earlier
    // result; a cancel-only status can acquire more informative evidence.
    Ok((
        LedgerState::Terminal(state),
        snapshot.worker_evidence.max(evidence),
        snapshot.cancel_requested,
    ))
}

// Validate the actual table contract instead of trusting header markers.
// A missing/nonunique requests table is not safe to serve even if the old
// application ID survived. This does not migrate or recreate anything.
fn validate_schema(db: &Connection) -> Result<(RequestId, Option<String>), LedgerError> {
    let invalid = |_| LedgerError::InvalidSchema;
    let app: i64 = db
        .pragma_query_value(None, "application_id", |r| r.get(0))
        .map_err(invalid)?;
    let version: i64 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(invalid)?;
    if app != APPLICATION_ID || version != SCHEMA_VERSION {
        return Err(LedgerError::InvalidSchema);
    }
    validate_table(
        db,
        "requests",
        true,
        &[
            ("request_id", "TEXT", 1, 1),
            ("principal", "TEXT", 1, 0),
            ("node", "TEXT", 1, 0),
            ("host_key", "TEXT", 1, 0),
            ("kind", "TEXT", 1, 0),
            ("payload_digest", "TEXT", 1, 0),
            ("state", "TEXT", 1, 0),
            ("created_at", "INTEGER", 1, 0),
            ("expires_at", "INTEGER", 1, 0),
            ("updated_at", "INTEGER", 1, 0),
            ("runtime_seconds", "INTEGER", 0, 0),
            ("profile_version", "INTEGER", 0, 0),
            ("memory_max_bytes", "INTEGER", 0, 0),
            ("worker_evidence", "TEXT", 1, 0),
            ("cancel_requested", "INTEGER", 1, 0),
        ],
    )?;
    validate_table(
        db,
        "ledger_identity",
        false,
        &[
            ("singleton", "INTEGER", 0, 1),
            ("id", "TEXT", 1, 0),
            ("writer_path", "TEXT", 0, 0),
        ],
    )?;
    let mut statement = db
        .prepare("SELECT singleton,id,writer_path FROM ledger_identity")
        .map_err(invalid)?;
    let mut rows = statement.query([]).map_err(invalid)?;
    let row = rows
        .next()
        .map_err(invalid)?
        .ok_or(LedgerError::InvalidSchema)?;
    let singleton: i64 = row.get(0).map_err(invalid)?;
    let identity: String = row.get(1).map_err(invalid)?;
    let writer_path: Option<String> = row.get(2).map_err(invalid)?;
    if singleton != 1 || rows.next().map_err(invalid)?.is_some() {
        return Err(LedgerError::InvalidSchema);
    }
    Ok((
        identity.parse().map_err(|_| LedgerError::InvalidSchema)?,
        writer_path,
    ))
}
fn validate_table(
    db: &Connection,
    table: &str,
    strict: bool,
    expected: &[(&str, &str, i64, i64)],
) -> Result<(), LedgerError> {
    let invalid = |_| LedgerError::InvalidSchema;
    let shape = db
        .query_row(
            "SELECT type,ncol,wr,strict FROM pragma_table_list WHERE schema='main' AND name=?1",
            [table],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .map_err(invalid)?;
    if shape.0 != "table"
        || shape.1 != expected.len() as i64
        || shape.2 != 0
        || shape.3 != i64::from(strict)
    {
        return Err(LedgerError::InvalidSchema);
    }
    let mut stmt = db.prepare(r#"SELECT name,type,"notnull",pk,hidden,dflt_value FROM pragma_table_xinfo(?1,'main') ORDER BY cid"#).map_err(invalid)?;
    let mut rows = stmt.query([table]).map_err(invalid)?;
    for &(name, ty, not_null, pk) in expected {
        let row = rows
            .next()
            .map_err(invalid)?
            .ok_or(LedgerError::InvalidSchema)?;
        let field_name: String = row.get(0).map_err(invalid)?;
        let field_type: String = row.get(1).map_err(invalid)?;
        let field_not_null: i64 = row.get(2).map_err(invalid)?;
        let field_pk: i64 = row.get(3).map_err(invalid)?;
        let hidden: i64 = row.get(4).map_err(invalid)?;
        let default: Option<String> = row.get(5).map_err(invalid)?;
        if field_name != name
            || field_type != ty
            || field_not_null != not_null
            || field_pk != pk
            || hidden != 0
            || default.is_some()
        {
            return Err(LedgerError::InvalidSchema);
        }
    }
    if rows.next().map_err(invalid)?.is_some() {
        return Err(LedgerError::InvalidSchema);
    }
    Ok(())
}
fn kind_storage(kind: RequestKind) -> &'static str {
    match kind {
        RequestKind::OrdinaryExecution => "ordinary",
        RequestKind::ProfiledExecution => "profiled",
        RequestKind::Deployment => "deployment",
    }
}
fn lookup(db: &Connection, id: RequestId) -> Result<Option<RequestSnapshot>, LedgerError> {
    let row = db.query_row(
        "SELECT principal,node,host_key,kind,payload_digest,state,created_at,expires_at,updated_at,runtime_seconds,profile_version,memory_max_bytes,worker_evidence,cancel_requested FROM requests WHERE request_id=?1",
        [id.to_string()], |row| Ok((
            row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?,
            row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?,
            row.get::<_, i64>(6)?, row.get::<_, i64>(7)?, row.get::<_, i64>(8)?,
            row.get::<_, Option<i64>>(9)?, row.get::<_, Option<i64>>(10)?, row.get::<_, Option<i64>>(11)?,
            row.get::<_, String>(12)?, row.get::<_, i64>(13)?,
        )),
    ).optional().map_err(storage)?;
    let Some((
        principal,
        node,
        host_key,
        kind,
        digest,
        state,
        created,
        expires,
        updated,
        runtime,
        version,
        memory,
        worker_evidence,
        cancel_requested,
    )) = row
    else {
        return Ok(None);
    };
    if expires <= created || updated < created {
        return Err(LedgerError::InvalidSchema);
    }
    let kind = match kind.as_str() {
        "ordinary" => RequestKind::OrdinaryExecution,
        "profiled" => RequestKind::ProfiledExecution,
        "deployment" => RequestKind::Deployment,
        _ => return Err(LedgerError::InvalidSchema),
    };
    let invalid = |_| LedgerError::InvalidSchema;
    let owner = RequestOwner::from_trusted_ledger(
        id,
        principal.parse().map_err(invalid)?,
        node.parse().map_err(|_| LedgerError::InvalidSchema)?,
        host_key.parse().map_err(invalid)?,
        kind,
    );
    let digest = digest.parse().map_err(|_| LedgerError::InvalidSchema)?;
    let state = LedgerState::from_storage(&state)?;
    let worker_evidence = WorkerEvidence::from_storage(&worker_evidence)?;
    let cancel_requested = match cancel_requested {
        0 => false,
        1 => true,
        _ => return Err(LedgerError::InvalidSchema),
    };
    if !worker_evidence.consistent(state, cancel_requested) {
        return Err(LedgerError::InvalidSchema);
    }
    let profile = match (runtime, version, memory) {
        (None, None, None) => None,
        (Some(runtime), Some(version), memory) => Some(
            ProfileBinding::from_wire(
                u64::try_from(runtime).map_err(|_| LedgerError::InvalidSchema)?,
                u64::try_from(version).map_err(|_| LedgerError::InvalidSchema)?,
                memory
                    .map(u64::try_from)
                    .transpose()
                    .map_err(|_| LedgerError::InvalidSchema)?,
            )
            .map_err(|_| LedgerError::InvalidSchema)?,
        ),
        _ => return Err(LedgerError::InvalidSchema),
    };
    let binding = RequestBinding::from_trusted_digest(owner, digest, profile)
        .map_err(|_| LedgerError::InvalidSchema)?;
    Ok(Some(RequestSnapshot {
        binding,
        state,
        worker_evidence,
        cancel_requested,
        created_at: created,
        expires_at: expires,
        updated_at: updated,
    }))
}
fn require_binding(
    snapshot: &RequestSnapshot,
    binding: &RequestBinding,
) -> Result<(), LedgerError> {
    if &snapshot.binding == binding {
        Ok(())
    } else {
        Err(LedgerError::BindingMismatch)
    }
}
fn transition(
    db: &Connection,
    snapshot: &mut RequestSnapshot,
    next: LedgerState,
    now: i64,
) -> Result<(), LedgerError> {
    let stamp = snapshot.updated_at.max(now);
    let changed = db
        .execute(
            "UPDATE requests SET state=?1,updated_at=?2 WHERE request_id=?3 AND state=?4",
            params![
                next.as_storage(),
                stamp,
                snapshot.binding.owner.request_id().to_string(),
                snapshot.state.as_storage()
            ],
        )
        .map_err(storage)?;
    if changed != 1 {
        return Err(LedgerError::InvalidTransition);
    }
    snapshot.state = next;
    snapshot.updated_at = stamp;
    Ok(())
}
fn protected_parent(path: &Path) -> Result<(), LedgerError> {
    if !path.is_absolute() {
        return Err(LedgerError::Storage);
    }
    let parent =
        fs::symlink_metadata(path.parent().ok_or(LedgerError::Storage)?).map_err(storage)?;
    if !parent.is_dir() {
        return Err(LedgerError::Storage);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if parent.mode() & 0o022 != 0 {
            return Err(LedgerError::Storage);
        }
    }
    Ok(())
}
fn open_file(path: &Path) -> Result<Connection, LedgerError> {
    protected_parent(path)?;
    let info = fs::symlink_metadata(path).map_err(storage)?;
    if !info.is_file() {
        return Err(LedgerError::Storage);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let parent =
            fs::symlink_metadata(path.parent().ok_or(LedgerError::Storage)?).map_err(storage)?;
        if info.mode() & 0o077 != 0
            || info.nlink() != 1
            || (parent.uid() != info.uid() && parent.uid() != 0)
        {
            return Err(LedgerError::Storage);
        }
    }
    // Windows ACLs are supplied and verified by the eventual deployment,
    // not inferred from Unix permission bits.
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = Connection::open_with_flags(path, flags).map_err(storage)?;
    db.busy_timeout(Duration::from_secs(3)).map_err(storage)?;
    db.pragma_update(None, "synchronous", "FULL")
        .map_err(storage)?;
    db.pragma_update(None, "trusted_schema", false)
        .map_err(storage)?;
    Ok(db)
}
