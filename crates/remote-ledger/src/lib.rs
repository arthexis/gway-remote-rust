//! Durable request identity and one-way dispatch claim. This ledger does not
//! execute anything, schedule work or reserve a node. A claimed mutation is
//! never safe to resend solely because an acknowledgement is unavailable.
#![forbid(unsafe_code)]

use remote_auth::{AuthenticatedNodeCall, NodeClass, RequestKind, RequestOwner};
use remote_protocol::{
    ActiveState, CancelObservation, CommitSha, ExecutionContext, GatewayExecArgs, NodeObservation,
    NodeReply, ProfileBinding, ProfileWireVersion, RequestId, ResultObservation, Sha256Digest,
    ShellCommand, StartRejection, TerminalState,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::{fmt, fs, num::NonZeroU32, path::Path, time::Duration};

mod catalog;
mod catalog_projection;
pub use catalog::provider_publication;
pub use catalog_projection::{CatalogProjection, ProjectionChange, ProjectionError};
#[cfg(feature = "demand-audit")]
pub mod demand_audit;
pub use catalog::{
    CatalogChange, CatalogError, CatalogHead, CatalogUpgrade, CatalogUpgradeSource,
    provider_catalog, provider_status,
};
mod legacy_import;
pub use legacy_import::{
    LegacyKindEvidence, LegacyProfileRow, LegacyProjectionError, LegacyRequestRow,
    project_legacy_request,
};
mod offline;
pub mod transfer;
pub use offline::{
    LegacyLimits, LegacyMaintenance, LegacyManifest, export_legacy_requests, stage_legacy_requests,
    verify_offline_installation_identity,
};
mod schema;
mod writer;
#[cfg(target_os = "linux")]
pub use writer::{
    CompletedLinuxExecution, LinuxExecution, LinuxRecovery, LinuxRuntimeError, LinuxTreeSlot,
};
pub use writer::{
    RecoveryDisposition, RecoveryEntry, RecoveryPage, WriterByteBudget, WriterContinuity,
    WriterSession,
};

const APPLICATION_ID: i64 = 0x4757_524c; // GWRL
const SCHEMA_VERSION: i64 = 11;
const PREVIOUS_SCHEMA_VERSION: i64 = 10;
const PROFILE_SCHEMA_VERSION: i64 = 13;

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
    MissingPayload,
    ElevationUnsupported,
    ExecutionContextUnsupported,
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
            Self::MissingPayload => "missing_private_payload",
            Self::ElevationUnsupported => "unsupported_elevation",
            Self::ExecutionContextUnsupported => "unsupported_execution_context",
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

/// Full immutable payload carried privately. Deliberately neither Serialize
/// nor derived Debug; ordinary records and status views never expose text.
#[derive(Clone, PartialEq, Eq)]
pub struct PrivateRequestPayload {
    text: String,
    context: ExecutionContext,
}
impl PrivateRequestPayload {
    /// Call only at an authorized, explicit diagnostic/execution boundary.
    pub fn as_str(&self) -> &str {
        &self.text
    }
    /// Exact private execution context. Do not expose env values through status/logging.
    pub fn context(&self) -> &ExecutionContext {
        &self.context
    }
}
impl fmt::Debug for PrivateRequestPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivateRequestPayload")
            .field("bytes", &self.text.len())
            .field("has_context", &(!self.context.is_empty()))
            .finish_non_exhaustive()
    }
}

/// Immutable owner, payload digest, profile and requested elevation.
/// Full text is a private input carrier; identity equality intentionally
/// compares the canonical digest instead of retaining text in observations.
#[derive(Clone, Debug)]
pub struct RequestBinding {
    owner: RequestOwner,
    payload_digest: Sha256Digest,
    profile: Option<ProfileBinding>,
    become_requested: bool,
    context_requested: bool,
    payload: Option<PrivateRequestPayload>,
}
impl PartialEq for RequestBinding {
    fn eq(&self, other: &Self) -> bool {
        self.owner == other.owner
            && self.payload_digest == other.payload_digest
            && self.profile == other.profile
            && self.become_requested == other.become_requested
            && self.context_requested == other.context_requested
    }
}
impl Eq for RequestBinding {}
impl RequestBinding {
    /// Only for trusted ledger decoded records or offline evidence. A new
    /// request cannot be reserved from this digest-only carrier.
    pub fn from_trusted_digest(
        owner: RequestOwner,
        payload_digest: Sha256Digest,
        profile: Option<ProfileBinding>,
    ) -> Result<Self, LedgerError> {
        Self::from_stored_digest(owner, payload_digest, profile, false, false)
    }
    fn from_stored_digest(
        owner: RequestOwner,
        payload_digest: Sha256Digest,
        profile: Option<ProfileBinding>,
        become_requested: bool,
        context_requested: bool,
    ) -> Result<Self, LedgerError> {
        if (owner.kind() == RequestKind::ProfiledExecution) != profile.is_some()
            || (owner.kind() == RequestKind::Deployment && (become_requested || context_requested))
        {
            return Err(LedgerError::BindingMismatch);
        }
        Ok(Self {
            owner,
            payload_digest,
            profile,
            become_requested,
            context_requested,
            payload: None,
        })
    }
    /// Legacy-compatible default: no explicit elevation requested, including
    /// historical commands whose text itself might contain "sudo".
    pub fn execution(
        owner: RequestOwner,
        command: &ShellCommand,
        profile: Option<ProfileBinding>,
    ) -> Result<Self, LedgerError> {
        Self::execution_with_become(owner, command, profile, false)
    }
    pub fn execution_with_become(
        owner: RequestOwner,
        command: &ShellCommand,
        profile: Option<ProfileBinding>,
        become_requested: bool,
    ) -> Result<Self, LedgerError> {
        Self::execution_with_context(
            owner,
            command,
            profile,
            become_requested,
            &ExecutionContext::default(),
        )
    }

    pub fn execution_with_context(
        owner: RequestOwner,
        command: &ShellCommand,
        profile: Option<ProfileBinding>,
        become_requested: bool,
        context: &ExecutionContext,
    ) -> Result<Self, LedgerError> {
        if !matches!(
            (owner.kind(), profile),
            (RequestKind::OrdinaryExecution, None) | (RequestKind::ProfiledExecution, Some(_))
        ) {
            return Err(LedgerError::BindingMismatch);
        }
        let mut binding =
            Self::with_payload(owner, command.as_str(), profile, become_requested, context)?;
        binding.payload = Some(PrivateRequestPayload {
            text: command.as_str().to_owned(),
            context: context.clone(),
        });
        Ok(binding)
    }
    /// Construct a serving submission from the current authenticated call,
    /// not from an RPC-supplied principal or route. Become never widens the
    /// restricted relay or provider-only boundary.
    pub fn authenticated_execution(
        call: &AuthenticatedNodeCall,
        args: &GatewayExecArgs,
        profile: Option<ProfileBinding>,
    ) -> Result<Self, LedgerError> {
        if call.route().endpoint().node() != args.node() {
            return Err(LedgerError::BindingMismatch);
        }
        if args.become_requested() && call.route().class() != NodeClass::Managed {
            return Err(LedgerError::ElevationUnsupported);
        }
        if !args.context().is_empty() && call.route().class() != NodeClass::Managed {
            return Err(LedgerError::ExecutionContextUnsupported);
        }
        if !args.budget().accepts_binding(profile) {
            return Err(LedgerError::BindingMismatch);
        }
        let owner = call
            .bind_new_request(args.request_id())
            .map_err(|_| LedgerError::BindingMismatch)?;
        Self::execution_with_context(
            owner,
            args.command(),
            profile,
            args.become_requested(),
            args.context(),
        )
    }
    /// Canonical provider deployment binding, not shell execution.
    pub fn deployment(
        owner: RequestOwner,
        application: &str,
        revision: CommitSha,
    ) -> Result<Self, LedgerError> {
        let bytes = application.as_bytes();
        if owner.kind() != RequestKind::Deployment
            || !(2..=40).contains(&bytes.len())
            || !bytes[0].is_ascii_lowercase()
            || !bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
        {
            return Err(LedgerError::BindingMismatch);
        }
        let canonical = format!(
            "deployment:{}",
            serde_json::to_string(&[application, &revision.to_string()]).map_err(storage)?
        );
        let mut binding =
            Self::with_payload(owner, &canonical, None, false, &ExecutionContext::default())?;
        binding.payload = Some(PrivateRequestPayload {
            text: canonical,
            context: ExecutionContext::default(),
        });
        Ok(binding)
    }
    fn with_payload(
        owner: RequestOwner,
        text: &str,
        profile: Option<ProfileBinding>,
        become_requested: bool,
        context: &ExecutionContext,
    ) -> Result<Self, LedgerError> {
        let mut tuple = vec![
            serde_json::json!(owner.node().as_str()),
            serde_json::json!(text),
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
        // Preserve the exact legacy digest for default/false. The typed
        // noninteractive elevation request has its own versioned suffix.
        if become_requested {
            tuple.push(serde_json::json!(["gway-elevation-v1", true]));
        }
        if !context.is_empty() {
            tuple.push(serde_json::json!([
                "gway-execution-context-v1",
                context.canonical_value()
            ]));
        }
        let canonical = serde_json::to_vec(&tuple).map_err(storage)?;
        let digest = Sha256Digest::from_bytes(Sha256::digest(canonical).into());
        Self::from_stored_digest(
            owner,
            digest,
            profile,
            become_requested,
            !context.is_empty(),
        )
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
    pub const fn become_requested(&self) -> bool {
        self.become_requested
    }
    pub const fn context_requested(&self) -> bool {
        self.context_requested
    }
    fn without_payload(&self) -> Self {
        Self {
            owner: self.owner.clone(),
            payload_digest: self.payload_digest,
            profile: self.profile,
            become_requested: self.become_requested,
            context_requested: self.context_requested,
            payload: None,
        }
    }
    fn storage_profile_id(&self) -> Option<&'static str> {
        use ProfileWireVersion::{RuntimeAndMemory, RuntimeOnly};
        use remote_protocol::ExecutionProfile::{Extended, Standard};
        self.profile
            .map(|binding| match (binding.profile(), binding.version()) {
                (Standard, RuntimeOnly) => "standard-v2",
                (Extended, RuntimeOnly) => "extended-v2",
                (Standard, RuntimeAndMemory) => "standard-v3",
                (Extended, RuntimeAndMemory) => "extended-v3",
            })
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
    legacy_exit_code: Option<i32>,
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
    /// The exact signed value in a correlated legacy worker result; absent
    /// when no code was supplied. Do not infer signal, OOM, or child status
    /// from the number alone; native OS outcomes will have a typed contract.
    pub const fn legacy_exit_code(&self) -> Option<i32> {
        self.legacy_exit_code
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
    byte_budget: Option<WriterByteBudget>,
    native_output: bool,
    native_resources: bool,
}
impl Ledger {
    /// Create only a fresh file at a trusted installation-owned path.
    /// Never initialize, migrate, overwrite or adopt a pre-existing DB.
    pub fn create_new(path: &Path) -> Result<Self, LedgerError> {
        Self::create_bound(path, None)
    }

    fn create_bound(path: &Path, writer_path: Option<&str>) -> Result<Self, LedgerError> {
        Self::initialize_bound(path, writer_path, None, false, |_| Ok(()))
    }

    fn initialize_bound(
        path: &Path,
        writer_path: Option<&str>,
        capacity: Option<u64>,
        native_resources: bool,
        populate: impl FnOnce(&Connection) -> Result<(), LedgerError>,
    ) -> Result<Self, LedgerError> {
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
        if let Some(bytes) = capacity {
            offline::cap_pages(&db, bytes)?;
        }
        let identity = RequestId::generate().map_err(storage)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)
            .map_err(storage)?;
        tx.pragma_update(
            None,
            "user_version",
            if native_resources {
                PROFILE_SCHEMA_VERSION
            } else {
                SCHEMA_VERSION
            },
        )
        .map_err(storage)?;
        schema::initialize(&tx)?;
        if native_resources {
            schema::initialize_resources(&tx)?;
        }
        tx.execute(
            "INSERT INTO ledger_identity VALUES (1,?1,?2)",
            params![identity.to_string(), writer_path],
        )
        .map_err(storage)?;
        populate(&tx)?;
        tx.commit().map_err(storage)?;
        Ok(Self {
            db,
            identity,
            record_limit: None,
            byte_budget: None,
            native_output: true,
            native_resources,
        })
    }

    /// Opens either supported schema without creating or migrating a DB.
    pub fn open_existing(path: &Path) -> Result<Self, LedgerError> {
        Self::open_bound(path, None)
    }

    fn open_bound(path: &Path, expected_writer_path: Option<&str>) -> Result<Self, LedgerError> {
        let mut db = open_file(path)?;
        let tx = db.transaction().map_err(storage)?;
        let (identity, writer_path, native_output, native_resources) = validate_schema(&tx)?;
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
            byte_budget: None,
            native_output,
            native_resources,
        })
    }

    /// Read-only observation. A changed/missing record is not synthesized.
    pub fn get(&self, id: RequestId) -> Result<Option<RequestSnapshot>, LedgerError> {
        lookup(&self.db, id)
    }

    /// Explicit read of the private payload. Uses the same current
    /// authenticated ownership as result/cancel; no new approval.
    pub fn private_payload(
        &mut self,
        call: &AuthenticatedNodeCall,
        id: RequestId,
    ) -> Result<PrivateRequestPayload, LedgerError> {
        let tx = self.db.transaction().map_err(storage)?;
        let snapshot = lookup(&tx, id)?.ok_or(LedgerError::UnknownRequest)?;
        snapshot
            .binding
            .owner
            .verify_followup(call, id)
            .map_err(|_| LedgerError::BindingMismatch)?;
        let payload = load_private_payload(&tx, &snapshot)?;
        tx.commit().map_err(storage)?;
        Ok(payload)
    }

    /// The first committed binding wins. Duplicate matching requests return
    /// existing state and original deadline without touching the journal.
    pub fn reserve(
        &mut self,
        binding: &RequestBinding,
        now: i64,
        expires: i64,
    ) -> Result<ReserveOutcome, LedgerError> {
        self.reserve_inner(binding, now, expires, false)
            .map(|(outcome, _)| outcome)
    }

    fn reserve_and_claim(
        &mut self,
        binding: &RequestBinding,
        now: i64,
        expires: i64,
    ) -> Result<ClaimOutcome, LedgerError> {
        if binding.become_requested
            || binding.context_requested
            || binding.owner.kind() == RequestKind::Deployment
        {
            return Err(LedgerError::InvalidTransition);
        }
        let (outcome, claim) = self.reserve_inner(binding, now, expires, true)?;
        match outcome {
            ReserveOutcome::Prior(row) => Ok(ClaimOutcome::Prior(row)),
            ReserveOutcome::Inserted(_) => Ok(ClaimOutcome::Claimed(
                claim.ok_or(LedgerError::InvalidTransition)?,
            )),
        }
    }

    fn reserve_inner(
        &mut self,
        binding: &RequestBinding,
        now: i64,
        expires: i64,
        claim_new: bool,
    ) -> Result<(ReserveOutcome, Option<DispatchClaim>), LedgerError> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if let Some(prior) = lookup(&tx, binding.owner.request_id())? {
            require_binding(&prior, binding)?;
            return Ok((ReserveOutcome::Prior(prior), None));
        }
        if expires <= now {
            return Err(LedgerError::InvalidDeadline);
        }
        // Admission only for new identities; existing requests and receipts
        // remain usable at capacity. Do not delete dedupe evidence to make room.
        let new_count = if let Some(limit) = self.record_limit {
            let count: u32 = tx
                .query_row("SELECT count(*) FROM requests", [], |row| row.get(0))
                .map_err(storage)?;
            if count >= limit.get() {
                return Err(LedgerError::Capacity);
            }
            Some(count + 1)
        } else {
            None
        };
        if let Some(budget) = self.byte_budget {
            budget.check_admission(&tx)?;
        }
        insert_binding(&tx, binding, now, expires)?;
        let owner = &binding.owner;
        tx.execute(
            "INSERT INTO request_events VALUES (?1,1,'reserved','none',0,?2,'reservation',NULL)",
            params![owner.request_id().to_string(), now],
        )
        .map_err(storage)?;
        let mut snapshot = RequestSnapshot {
            binding: binding.without_payload(),
            state: LedgerState::Reserved,
            worker_evidence: WorkerEvidence::None,
            cancel_requested: false,
            legacy_exit_code: None,
            created_at: now,
            expires_at: expires,
            updated_at: now,
        };
        let claim = if claim_new {
            transition(&tx, &mut snapshot, LedgerState::Dispatching, now)?;
            Some(DispatchClaim {
                ledger_id: self.identity,
                binding: binding.without_payload(),
            })
        } else {
            None
        };
        // Include overflow pages, index splits and all initial events.
        // A failed capacity check rolls back the entire reservation.
        if let Some(budget) = self.byte_budget {
            budget.check_pages(&tx, new_count.ok_or(LedgerError::InvalidSchema)?)?;
        }
        tx.commit().map_err(storage)?;
        Ok((ReserveOutcome::Inserted(snapshot), claim))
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
        // This increment persists the typed intent but does not implement
        // a capable peer transport. Until that contract exists, no elevated
        // submission may win a dispatch claim or silently use legacy wire.
        if snapshot.binding.become_requested {
            return Err(LedgerError::ElevationUnsupported);
        }
        if snapshot.binding.context_requested {
            return Err(LedgerError::ExecutionContextUnsupported);
        }
        // Do not claim a mutation with absent or corrupted private payload.
        load_private_payload(&tx, &snapshot)?;
        transition(&tx, &mut snapshot, LedgerState::Dispatching, now)?;
        tx.commit().map_err(storage)?;
        Ok(ClaimOutcome::Claimed(DispatchClaim {
            ledger_id: self.identity,
            binding: binding.without_payload(),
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
        self.reconcile_observation(request_id, reply, now, |binding| {
            binding
                .owner
                .verify_followup(call, request_id)
                .map_err(|_| LedgerError::BindingMismatch)
        })
    }

    fn reconcile_local(
        &mut self,
        binding: &RequestBinding,
        reply: &NodeReply,
        now: i64,
    ) -> Result<RequestSnapshot, LedgerError> {
        self.reconcile_observation(binding.owner.request_id(), reply, now, |prior| {
            if prior == binding {
                Ok(())
            } else {
                Err(LedgerError::BindingMismatch)
            }
        })
    }

    fn reconcile_observation(
        &mut self,
        request_id: RequestId,
        reply: &NodeReply,
        now: i64,
        verify: impl FnOnce(&RequestBinding) -> Result<(), LedgerError>,
    ) -> Result<RequestSnapshot, LedgerError> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut snapshot = lookup(&tx, request_id)?.ok_or(LedgerError::UnknownRequest)?;
        let binding = &snapshot.binding;
        verify(binding)?;
        // Legacy NodeReply lacks effective elevation evidence. Its arrival
        // is not permission to claim this request ran with elevated rights.
        if binding.become_requested {
            return Err(LedgerError::ElevationUnsupported);
        }
        if binding.context_requested {
            return Err(LedgerError::ExecutionContextUnsupported);
        }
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
        // Only the correlated terminal result carries actual legacy code
        // evidence. Cancel/status/expiry and active receipts cannot erase it.
        let observed_code = match reply.observation() {
            NodeObservation::Result(ResultObservation::Terminal { exit_code, .. }) => *exit_code,
            _ => None,
        };
        let next_code = match (snapshot.legacy_exit_code, observed_code) {
            (Some(prior), Some(new)) if prior != new => return Err(LedgerError::InvalidTransition),
            (Some(prior), _) => Some(prior),
            (None, code) => code,
        };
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
            && next_code == snapshot.legacy_exit_code
        {
            return Ok(snapshot);
        }
        append_event(
            &tx,
            &mut snapshot,
            EventObservation {
                state: next_state,
                worker_evidence: next_evidence,
                cancel_requested: cancel,
                legacy_exit_code: next_code,
                origin: EventOrigin::Worker,
            },
            now,
        )?;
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
fn validate_schema(
    db: &Connection,
) -> Result<(RequestId, Option<String>, bool, bool), LedgerError> {
    let invalid = |_| LedgerError::InvalidSchema;
    let app: i64 = db
        .pragma_query_value(None, "application_id", |r| r.get(0))
        .map_err(invalid)?;
    let version: i64 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(invalid)?;
    if app != APPLICATION_ID {
        return Err(LedgerError::InvalidSchema);
    }
    let (base, native_catalog) = catalog::base_shape(version);
    if !matches!(
        base,
        PREVIOUS_SCHEMA_VERSION | SCHEMA_VERSION | PROFILE_SCHEMA_VERSION
    ) {
        return Err(LedgerError::InvalidSchema);
    }
    let native_resources = base == PROFILE_SCHEMA_VERSION;
    let native_output = base != PREVIOUS_SCHEMA_VERSION;
    schema::validate(db, native_output, native_resources, native_catalog)?;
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
        native_output,
        native_resources,
    ))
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
        "SELECT principal,node,host_key,kind,payload_digest,state,created_at,expires_at,updated_at,runtime_seconds,profile_version,memory_max_bytes,worker_evidence,cancel_requested,become_requested,legacy_exit_code,context_requested FROM request_current WHERE request_id=?1",
        [id.to_string()], |row| Ok((
            row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?,
            row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?,
            row.get::<_, i64>(6)?, row.get::<_, i64>(7)?, row.get::<_, i64>(8)?,
            row.get::<_, Option<i64>>(9)?, row.get::<_, Option<i64>>(10)?, row.get::<_, Option<i64>>(11)?,
            row.get::<_, String>(12)?, row.get::<_, i64>(13)?, row.get::<_,i64>(14)?, row.get::<_,Option<i32>>(15)?, row.get::<_,i64>(16)?,
        )),
    ).optional().map_err(|_| LedgerError::InvalidSchema)?;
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
        become_requested,
        legacy_exit_code,
        context_requested,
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
    if !worker_evidence.consistent(state, cancel_requested)
        || (legacy_exit_code.is_some()
            && (kind == RequestKind::Deployment
                || !matches!(state, LedgerState::Terminal(_))
                || worker_evidence < WorkerEvidence::TerminalResult))
        || (state == LedgerState::Terminal(TerminalState::Succeeded)
            && (legacy_exit_code.is_some_and(|code| code != 0)
                || (worker_evidence == WorkerEvidence::TerminalResult
                    && legacy_exit_code != Some(0))))
    {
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
    let become_requested = match become_requested {
        0 => false,
        1 => true,
        _ => return Err(LedgerError::InvalidSchema),
    };
    let context_requested = match context_requested {
        0 => false,
        1 => true,
        _ => return Err(LedgerError::InvalidSchema),
    };
    // Schema 9 has no transport capable of attesting effective elevation or execution context.
    // Even a restored/tampered ledger cannot convert intent into dispatch.
    if (become_requested || context_requested)
        && !matches!(
            state,
            LedgerState::Reserved | LedgerState::ExpiredBeforeDispatch
        )
    {
        return Err(LedgerError::InvalidSchema);
    }
    let binding = RequestBinding::from_stored_digest(
        owner,
        digest,
        profile,
        become_requested,
        context_requested,
    )
    .map_err(|_| LedgerError::InvalidSchema)?;
    Ok(Some(RequestSnapshot {
        binding,
        state,
        worker_evidence,
        cancel_requested,
        legacy_exit_code,
        created_at: created,
        expires_at: expires,
        updated_at: updated,
    }))
}
fn load_private_payload(
    db: &Connection,
    snapshot: &RequestSnapshot,
) -> Result<PrivateRequestPayload, LedgerError> {
    let (text, context_json) = db
        .query_row(
            "SELECT payload,context_json FROM request_payloads WHERE request_id=?1",
            [snapshot.binding.owner.request_id().to_string()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .optional()
        .map_err(|_| LedgerError::InvalidSchema)?
        .ok_or(LedgerError::MissingPayload)?;
    let original = &snapshot.binding;
    let context = match context_json {
        None if !original.context_requested => ExecutionContext::default(),
        Some(raw) if original.context_requested => {
            let ctx = ExecutionContext::decode_private(raw.as_bytes())
                .map_err(|_| LedgerError::InvalidSchema)?;
            if ctx.is_empty()
                || serde_json::to_string(&ctx.canonical_value()).map_err(storage)? != raw
            {
                return Err(LedgerError::InvalidSchema);
            }
            ctx
        }
        _ => return Err(LedgerError::InvalidSchema),
    };
    let computed = match original.owner.kind() {
        RequestKind::Deployment => {
            let body = text
                .strip_prefix("deployment:")
                .ok_or(LedgerError::InvalidSchema)?;
            let [app, rev]: [String; 2] =
                serde_json::from_str(body).map_err(|_| LedgerError::InvalidSchema)?;
            let revision = rev
                .parse::<CommitSha>()
                .map_err(|_| LedgerError::InvalidSchema)?;
            let computed = RequestBinding::deployment(original.owner.clone(), &app, revision)
                .map_err(|_| LedgerError::InvalidSchema)?;
            if computed.payload.as_ref().map(PrivateRequestPayload::as_str) != Some(text.as_str()) {
                return Err(LedgerError::InvalidSchema);
            }
            computed
        }
        _ => {
            let command =
                ShellCommand::new(text.clone()).map_err(|_| LedgerError::InvalidSchema)?;
            RequestBinding::execution_with_context(
                original.owner.clone(),
                &command,
                original.profile,
                original.become_requested,
                &context,
            )
            .map_err(|_| LedgerError::InvalidSchema)?
        }
    };
    if computed != *original {
        return Err(LedgerError::InvalidSchema);
    }
    Ok(PrivateRequestPayload { text, context })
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
#[derive(Clone, Copy)]
enum EventOrigin {
    Dispatch,
    Worker,
}
impl EventOrigin {
    fn as_storage(self) -> &'static str {
        match self {
            Self::Dispatch => "dispatch",
            Self::Worker => "worker",
        }
    }
}

fn transition(
    db: &Connection,
    snapshot: &mut RequestSnapshot,
    next: LedgerState,
    now: i64,
) -> Result<(), LedgerError> {
    append_event(
        db,
        snapshot,
        EventObservation {
            state: next,
            worker_evidence: snapshot.worker_evidence,
            cancel_requested: snapshot.cancel_requested,
            legacy_exit_code: snapshot.legacy_exit_code,
            origin: EventOrigin::Dispatch,
        },
        now,
    )
}
/// One complete append-only event, never independent state/code updates.
struct EventObservation {
    state: LedgerState,
    worker_evidence: WorkerEvidence,
    cancel_requested: bool,
    legacy_exit_code: Option<i32>,
    origin: EventOrigin,
}

fn append_event(
    db: &Connection,
    snapshot: &mut RequestSnapshot,
    observation: EventObservation,
    now: i64,
) -> Result<(), LedgerError> {
    let EventObservation {
        state: next,
        worker_evidence,
        cancel_requested,
        legacy_exit_code,
        origin,
    } = observation;
    let stamp = snapshot.updated_at.max(now);
    let changed=db.execute(
        "INSERT INTO request_events(request_id,event_no,state,worker_evidence,cancel_requested,observed_at,origin,legacy_exit_code)
         SELECT request_id,event_no+1,?1,?2,?3,?4,?5,?6 FROM request_current
         WHERE request_id=?7 AND state=?8 AND worker_evidence=?9 AND cancel_requested=?10 AND updated_at=?11 AND legacy_exit_code IS ?12",
        params![next.as_storage(),worker_evidence.as_storage(),i64::from(cancel_requested),stamp,origin.as_storage(),legacy_exit_code,
            snapshot.binding.owner.request_id().to_string(),snapshot.state.as_storage(),snapshot.worker_evidence.as_storage(),
            i64::from(snapshot.cancel_requested),snapshot.updated_at,snapshot.legacy_exit_code],
    ).map_err(storage)?;
    if changed != 1 {
        return Err(LedgerError::InvalidTransition);
    }
    snapshot.state = next;
    snapshot.worker_evidence = worker_evidence;
    snapshot.cancel_requested = cancel_requested;
    snapshot.legacy_exit_code = legacy_exit_code;
    snapshot.updated_at = stamp;
    Ok(())
}

fn insert_binding(
    tx: &Connection,
    binding: &RequestBinding,
    now: i64,
    expires: i64,
) -> Result<(), LedgerError> {
    let payload = binding
        .payload
        .as_ref()
        .ok_or(LedgerError::MissingPayload)?;
    let owner = &binding.owner;
    let profile_id = binding.storage_profile_id();
    tx.execute(
        "INSERT INTO requests VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![
            owner.request_id().to_string(),
            owner.principal().to_string(),
            owner.node().as_str(),
            owner.host_key().storage_digest().to_string(),
            kind_storage(owner.kind()),
            binding.payload_digest.to_string(),
            now,
            expires,
            profile_id,
            i64::from(binding.become_requested),
            i64::from(binding.context_requested)
        ],
    )
    .map_err(storage)?;
    let context_json = if payload.context.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&payload.context.canonical_value()).map_err(storage)?)
    };
    tx.execute(
        "INSERT INTO request_payloads VALUES (?1,?2,?3)",
        params![
            owner.request_id().to_string(),
            payload.as_str(),
            context_json
        ],
    )
    .map_err(storage)?;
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
fn validate_file(path: &Path) -> Result<fs::Metadata, LedgerError> {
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
    Ok(info)
}
fn open_file(path: &Path) -> Result<Connection, LedgerError> {
    validate_file(path)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = Connection::open_with_flags(path, flags).map_err(storage)?;
    db.busy_timeout(Duration::from_secs(3)).map_err(storage)?;
    db.pragma_update(None, "foreign_keys", true)
        .map_err(storage)?;
    db.pragma_update(None, "recursive_triggers", true)
        .map_err(storage)?;
    db.pragma_update(None, "synchronous", "FULL")
        .map_err(storage)?;
    db.pragma_update(None, "secure_delete", true)
        .map_err(storage)?;
    db.pragma_update(None, "trusted_schema", false)
        .map_err(storage)?;
    Ok(db)
}
