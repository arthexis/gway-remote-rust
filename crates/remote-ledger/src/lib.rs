//! Durable request identity and one-way dispatch claim. This ledger does not
//! execute anything, schedule work or reserve a node. A claimed mutation is
//! never safe to resend solely because an acknowledgement is unavailable.
#![forbid(unsafe_code)]

use remote_auth::{RequestKind, RequestOwner};
use remote_protocol::{RequestId, Sha256Digest, StartRejection, TerminalState};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{fmt, fs, path::Path, time::Duration};

const APPLICATION_ID: i64 = 0x4757_524c; // GWRL
const SCHEMA_VERSION: i64 = 1;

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

/// Whole immutable binding. The serving layer obtains owner from the
/// authenticated route and computes the digest of the exact canonical command
/// or provider deployment payload, including the negotiated budget/revision.
/// No plaintext command or credential is stored by this increment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestBinding {
    owner: RequestOwner,
    payload_digest: Sha256Digest,
}
impl RequestBinding {
    pub const fn new(owner: RequestOwner, payload_digest: Sha256Digest) -> Self {
        Self {
            owner,
            payload_digest,
        }
    }
    pub fn owner(&self) -> &RequestOwner {
        &self.owner
    }
    pub const fn payload_digest(&self) -> Sha256Digest {
        self.payload_digest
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestSnapshot {
    binding: RequestBinding,
    state: LedgerState,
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

pub struct Ledger {
    db: Connection,
    identity: RequestId,
}
impl Ledger {
    /// Create only a fresh file at a trusted installation-owned path.
    /// Never initialize, migrate, overwrite or adopt a pre-existing DB.
    pub fn create_new(path: &Path) -> Result<Self, LedgerError> {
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
            "CREATE TABLE ledger_identity (singleton INTEGER PRIMARY KEY CHECK(singleton=1), id TEXT NOT NULL);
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
                updated_at INTEGER NOT NULL CHECK(updated_at>=created_at)
             ) STRICT;",
        ).map_err(storage)?;
        tx.execute(
            "INSERT INTO ledger_identity VALUES (1,?1)",
            [identity.to_string()],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)?;
        Ok(Self { db, identity })
    }

    /// Opens exactly our schema; never creates or migrates an existing DB.
    pub fn open_existing(path: &Path) -> Result<Self, LedgerError> {
        let db = open_file(path)?;
        let app: i64 = db
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .map_err(storage)?;
        let version: i64 = db
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(storage)?;
        if app != APPLICATION_ID || version != SCHEMA_VERSION {
            return Err(LedgerError::InvalidSchema);
        }
        let identity: String = db
            .query_row(
                "SELECT id FROM ledger_identity WHERE singleton=1",
                [],
                |r| r.get(0),
            )
            .map_err(|_| LedgerError::InvalidSchema)?;
        let identity = identity.parse().map_err(|_| LedgerError::InvalidSchema)?;
        Ok(Self { db, identity })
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
        let owner = &binding.owner;
        tx.execute(
            "INSERT INTO requests VALUES (?1,?2,?3,?4,?5,?6,'reserved',?7,?8,?7)",
            params![
                owner.request_id().to_string(),
                owner.principal().to_string(),
                owner.node().as_str(),
                owner.host_key().storage_digest().to_string(),
                kind_storage(owner.kind()),
                binding.payload_digest.to_string(),
                now,
                expires
            ],
        )
        .map_err(storage)?;
        let snapshot = RequestSnapshot {
            binding: binding.clone(),
            state: LedgerState::Reserved,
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
        "SELECT principal,node,host_key,kind,payload_digest,state,created_at,expires_at,updated_at FROM requests WHERE request_id=?1",
        [id.to_string()], |row| Ok((
            row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?,
            row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?,
            row.get::<_, i64>(6)?, row.get::<_, i64>(7)?, row.get::<_, i64>(8)?,
        )),
    ).optional().map_err(storage)?;
    let Some((principal, node, host_key, kind, digest, state, created, expires, updated)) = row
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
    Ok(Some(RequestSnapshot {
        binding: RequestBinding::new(owner, digest),
        state,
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
        if info.mode() & 0o077 != 0 || (parent.uid() != info.uid() && parent.uid() != 0) {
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
