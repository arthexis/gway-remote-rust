//! Installation-level writer lifecycle. This is a process ownership lock,
//! not an operator approval, device reservation, or wrapper for sudo.
use super::*;
use std::{ffi::OsStr, fs::TryLockError, io::Read, num::NonZeroU32};

const LOCK_NAME: &str = ".remote-ledger-writer.lock";
const MAX_RECOVERY_PAGE: u32 = 256;

/// Hold this session from before accepting a mutation until all dispatch
/// tasks have stopped. The database closes before the lock is released.
/// A persistent empty lock file is not evidence of a living process.
pub struct WriterSession {
    pub(super) ledger: Ledger,
    _lease: fs::File,
}

/// Exact quiescent image retained by an independent continuity authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriterContinuity {
    pub ledger_id: RequestId,
    pub image_sha256: Sha256Digest,
}

impl WriterSession {
    pub(super) fn initialize_catalog(
        path: &Path,
        record_limit: NonZeroU32,
        budget: WriterByteBudget,
    ) -> Result<Self, LedgerError> {
        let canonical = writer_path(path)?;
        let lease = acquire(path, true)?;
        offline::standalone(path)?;
        budget.check_space(path, 0)?;
        let mut ledger = Ledger::initialize_bound(
            path,
            Some(&canonical),
            Some(budget.database_bytes),
            false,
            |db| {
                budget.validate(db)?;
                catalog::initialize(db)?;
                db.pragma_update(None, "user_version", catalog::VERSION)
                    .map_err(storage)?;
                validate_schema(db)?;
                Ok(())
            },
        )?;
        ledger.record_limit = Some(record_limit);
        ledger.byte_budget = Some(budget);
        Ok(Self {
            ledger,
            _lease: lease,
        })
    }

    /// Open under the exclusive writer lease and compare against the latest
    /// independently retained checkpoint. The caller must fail closed if
    /// freshness cannot be verified or a prior writer may have advanced.
    pub fn open_bounded_with_continuity(
        path: &Path,
        record_limit: NonZeroU32,
        budget: WriterByteBudget,
        expected: WriterContinuity,
    ) -> Result<Self, LedgerError> {
        let writer = Self::open_bounded(path, record_limit, budget)?;
        if writer.continuity_checkpoint()? != expected {
            return Err(LedgerError::BindingMismatch);
        }
        Ok(writer)
    }

    /// Capture a clean image while holding this writer's installation lease.
    /// Publish it to the continuity authority only after draining writes.
    /// The authority must mark the checkpoint unusable before any subsequent
    /// mutation can run, including accepting another claim.
    pub fn continuity_checkpoint(&self) -> Result<WriterContinuity, LedgerError> {
        let budget = self.ledger.byte_budget.ok_or(LedgerError::Capacity)?;
        let path = Path::new(self.ledger.db.path().ok_or(LedgerError::Storage)?);
        let bytes = offline::check_image(path, budget.database_bytes)?;
        offline::check_size(&self.ledger.db, bytes)?;
        Ok(WriterContinuity {
            ledger_id: self.ledger_id(),
            image_sha256: image_digest(path, bytes, budget.database_bytes)?,
        })
    }

    /// Record-only compatibility entry point for preview callers.
    pub fn create_new(path: &Path, record_limit: NonZeroU32) -> Result<Self, LedgerError> {
        Self::start(path, record_limit, None, true, false)
    }

    /// Record-only compatibility entry point. Never use as fallback when
    /// bounded startup fails.
    pub fn open_existing(path: &Path, record_limit: NonZeroU32) -> Result<Self, LedgerError> {
        Self::start(path, record_limit, None, false, false)
    }

    /// Require a protected stationary local installation with one writer.
    /// Keep rollback journal headroom outside the main file ceiling.
    pub fn create_bounded(
        path: &Path,
        record_limit: NonZeroU32,
        budget: WriterByteBudget,
    ) -> Result<Self, LedgerError> {
        Self::start(path, record_limit, Some(budget), true, false)
    }

    /// Supply the installation budget again on every restart. Only clean
    /// rollback-mode images qualify. A retained journal needs separate
    /// recovery under exclusive maintenance control. Never delete it here.
    pub fn open_bounded(
        path: &Path,
        record_limit: NonZeroU32,
        budget: WriterByteBudget,
    ) -> Result<Self, LedgerError> {
        Self::start(path, record_limit, Some(budget), false, false)
    }

    /// Explicit provisioning of a fresh node ledger for the opt-in profile broker.
    pub fn create_bounded_profiled(
        path: &Path,
        record_limit: NonZeroU32,
        budget: WriterByteBudget,
    ) -> Result<Self, LedgerError> {
        Self::start(path, record_limit, Some(budget), true, true)
    }

    pub fn supports_linux_resources(&self) -> bool {
        self.ledger.native_resources
    }

    fn start(
        path: &Path,
        record_limit: NonZeroU32,
        budget: Option<WriterByteBudget>,
        create: bool,
        native_resources: bool,
    ) -> Result<Self, LedgerError> {
        if !create && !fs::symlink_metadata(path).map_err(storage)?.is_file() {
            return Err(LedgerError::Storage);
        }
        let canonical = writer_path(path)?;
        let lease = acquire(path, create)?;
        let mut ledger = if create {
            if let Some(limit) = budget {
                offline::standalone(path)?;
                limit.check_space(path, 0)?;
            }
            Ledger::initialize_bound(
                path,
                Some(&canonical),
                budget.map(|b| b.database_bytes),
                native_resources,
                |db| {
                    if let Some(limit) = budget {
                        limit.validate(db)?;
                    }
                    Ok(())
                },
            )?
        } else {
            if let Some(limit) = budget {
                offline::check_image(path, limit.database_bytes)?;
            }
            let ledger = Ledger::open_bound(path, Some(&canonical))?;
            if let Some(limit) = budget {
                offline::check_size(&ledger.db, validate_file(path)?.len())?;
                offline::cap_pages(&ledger.db, limit.database_bytes)?;
                limit.validate(&ledger.db)?;
            }
            ledger
        };
        ledger.record_limit = Some(record_limit);
        ledger.byte_budget = budget;
        Ok(Self {
            ledger,
            _lease: lease,
        })
    }

    /// Correlate in-flight observations with this store across writer restarts.
    /// This identifier conveys no authority.
    pub fn ledger_id(&self) -> RequestId {
        self.ledger.identity
    }

    pub fn get(&self, id: RequestId) -> Result<Option<RequestSnapshot>, LedgerError> {
        self.ledger.get(id)
    }

    pub fn private_payload(
        &mut self,
        call: &AuthenticatedNodeCall,
        id: RequestId,
    ) -> Result<PrivateRequestPayload, LedgerError> {
        self.ledger.private_payload(call, id)
    }

    pub fn reserve(
        &mut self,
        binding: &RequestBinding,
        now: i64,
        expires: i64,
    ) -> Result<ReserveOutcome, LedgerError> {
        self.ledger.reserve(binding, now, expires)
    }

    /// Node-side acceptance. Commit a new binding and its one-way claim
    /// together. An existing ID can only return its prior state.
    pub fn reserve_and_claim(
        &mut self,
        binding: &RequestBinding,
        now: i64,
        expires: i64,
    ) -> Result<ClaimOutcome, LedgerError> {
        self.ledger.reserve_and_claim(binding, now, expires)
    }

    /// Record evidence from the trusted local runtime after the receiver
    /// has checked its installed identity. Never use for gateway RPCs.
    pub fn reconcile_local(
        &mut self,
        binding: &RequestBinding,
        reply: &NodeReply,
        now: i64,
    ) -> Result<RequestSnapshot, LedgerError> {
        self.ledger.reconcile_local(binding, reply, now)
    }

    pub fn claim(
        &mut self,
        binding: &RequestBinding,
        now: i64,
    ) -> Result<ClaimOutcome, LedgerError> {
        self.ledger.claim(binding, now)
    }

    pub fn record_dispatch(
        &mut self,
        claim: DispatchClaim,
        evidence: DispatchEvidence,
        now: i64,
    ) -> Result<RequestSnapshot, LedgerError> {
        self.ledger.record_dispatch(claim, evidence, now)
    }

    pub fn reconcile_worker(
        &mut self,
        call: &AuthenticatedNodeCall,
        id: RequestId,
        reply: &NodeReply,
        now: i64,
    ) -> Result<RequestSnapshot, LedgerError> {
        self.ledger.reconcile_worker(call, id, reply, now)
    }

    /// Enumerate nonterminal dispatch evidence in stable ID order, before
    /// serving requests. Each page is one read snapshot; callers must not
    /// change the ledger while walking pages. Never dispatch from this list.
    /// A still unclaimed row has no persisted payload to replay after restart.
    pub fn recovery_page(
        &mut self,
        after: Option<RequestId>,
        limit: NonZeroU32,
        now: i64,
    ) -> Result<RecoveryPage, LedgerError> {
        let limit = limit.get().min(MAX_RECOVERY_PAGE) as usize;
        let tx = self.ledger.db.transaction().map_err(storage)?;
        let ids = {
            // Separate cursor and first-page SQL so SQLite can seek by PK.
            // Exclude only known completed states; corrupted/unknown states
            // must reach lookup() and fail rather than vanish from recovery.
            const FILTER: &str = "(state IS NULL OR state NOT IN ('expired_before_dispatch',
                'capacity_exhausted','capacity_or_admission','succeeded','failed',
                'cancelled','timed_out','unknown'))";
            let sql = if after.is_some() {
                format!(
                    "SELECT request_id FROM request_current WHERE request_id > ?1 AND {FILTER} ORDER BY request_id LIMIT ?2"
                )
            } else {
                format!(
                    "SELECT request_id FROM request_current WHERE {FILTER} ORDER BY request_id LIMIT ?2"
                )
            };
            let mut statement = tx.prepare(&sql).map_err(storage)?;
            let rows = statement
                .query_map(
                    params![after.map(|id| id.to_string()), (limit + 1) as i64],
                    |row| row.get::<_, String>(0),
                )
                .map_err(storage)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(storage)?
        };
        let mut entries = Vec::with_capacity(limit.min(ids.len()));
        for id in ids.iter().take(limit) {
            let id: RequestId = id.parse().map_err(|_| LedgerError::InvalidSchema)?;
            let snapshot = lookup(&tx, id)?.ok_or(LedgerError::InvalidSchema)?;
            let disposition = match snapshot.state() {
                LedgerState::Reserved if now >= snapshot.expires_at() => {
                    RecoveryDisposition::UnclaimedExpired
                }
                LedgerState::Reserved => RecoveryDisposition::Unclaimed,
                LedgerState::Dispatching | LedgerState::Uncertain => {
                    RecoveryDisposition::PossiblySent
                }
                LedgerState::Dispatched => RecoveryDisposition::DeliveryConfirmed,
                _ => return Err(LedgerError::InvalidSchema),
            };
            entries.push(RecoveryEntry {
                snapshot,
                disposition,
            });
        }
        let next_after = if ids.len() > limit {
            Some(
                entries
                    .last()
                    .ok_or(LedgerError::InvalidSchema)?
                    .snapshot
                    .binding()
                    .owner()
                    .request_id(),
            )
        } else {
            None
        };
        tx.commit().map_err(storage)?;
        Ok(RecoveryPage {
            entries,
            next_after,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryDisposition {
    /// No dispatch claim was committed; only an authenticated matching request
    /// with its exact payload could later claim before the original deadline.
    Unclaimed,
    /// No claim, deadline passed. No retry or worker failure is inferred.
    UnclaimedExpired,
    /// An attempt may have reached the worker. Follow up without redispatch.
    PossiblySent,
    /// Delivery established, completion not yet established. Follow up only.
    DeliveryConfirmed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryEntry {
    pub snapshot: RequestSnapshot,
    pub disposition: RecoveryDisposition,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryPage {
    pub entries: Vec<RecoveryEntry>,
    /// Cursor for the next page. None means end of this walk.
    pub next_after: Option<RequestId>,
}

// Every serving ledger is bound to its canonical installation path at
// creation, including Windows where stable std does not expose link count.
// Offline migration must deliberately create/rebind a staged store, not
// silently claim a copied or hardlinked live database.
pub(super) fn writer_path(path: &Path) -> Result<String, LedgerError> {
    protected_parent(path)?;
    let parent = path
        .parent()
        .ok_or(LedgerError::Storage)?
        .canonicalize()
        .map_err(storage)?;
    let file = path.file_name().ok_or(LedgerError::Storage)?;
    let canonical = parent.join(file);
    canonical
        .to_str()
        .map(str::to_owned)
        .ok_or(LedgerError::Storage)
}

pub(super) fn acquire(path: &Path, create: bool) -> Result<fs::File, LedgerError> {
    protected_parent(path)?;
    if path.file_name() == Some(OsStr::new(LOCK_NAME)) {
        return Err(LedgerError::Storage);
    }
    let lock = path.parent().ok_or(LedgerError::Storage)?.join(LOCK_NAME);
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let created = if create {
        options.open(&lock).map(Some)
    } else {
        Ok(None)
    };
    let file = match created {
        Ok(Some(file)) => file,
        result => {
            if let Err(error) = result
                && error.kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(storage(error));
            }
            // Trusted installation directory; never follow a preexisting
            // symlink or replace/unlink a lock file, including on restart.
            validate_lock(&fs::symlink_metadata(&lock).map_err(storage)?)?;
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&lock)
                .map_err(storage)?
        }
    };
    validate_lock(&file.metadata().map_err(storage)?)?;
    file.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => LedgerError::WriterBusy,
        TryLockError::Error(_) => LedgerError::Storage,
    })?;
    Ok(file)
}

fn validate_lock(metadata: &fs::Metadata) -> Result<(), LedgerError> {
    if !metadata.is_file() || metadata.len() != 0 {
        return Err(LedgerError::Storage);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o077 != 0 || metadata.nlink() != 1 {
            return Err(LedgerError::Storage);
        }
    }
    Ok(())
}

/// Explicit per-session policy. File lengths include all SQLite pages, even
/// free ones. They exclude filesystem allocation overhead and sidecars.
/// Keep the budget stable across serving restarts. Reconfiguration belongs
/// to protected maintenance, never to a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriterByteBudget {
    /// Maximum committed main file size after accepting a new request.
    pub admission_bytes: u64,
    /// Hard SQLite page ceiling including space for follow-up events.
    /// At least one whole page above admission is required to open. New
    /// identities also need room for remaining events and B-tree splits.
    /// On write failure preserve the last confirmed state, restore capacity
    /// under maintenance and reconcile by ID without repeating dispatch.
    pub database_bytes: u64,
    /// Additional volume space for rollback journals, metadata and other
    /// users. This sample cannot reserve blocks against competing writes.
    pub spare_bytes: std::num::NonZeroU64,
}

impl WriterByteBudget {
    fn validate(self, db: &Connection) -> Result<(), LedgerError> {
        let mode: String = db
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .map_err(storage)?;
        if mode != "delete" {
            return Err(LedgerError::InvalidSchema);
        }
        let page_size: u32 = db
            .pragma_query_value(None, "page_size", |r| r.get(0))
            .map_err(storage)?;
        let max_pages: u32 = db
            .pragma_query_value(None, "max_page_count", |r| r.get(0))
            .map_err(storage)?;
        let admission = self.admission_bytes / u64::from(page_size);
        if admission == 0 || admission >= u64::from(max_pages) {
            return Err(LedgerError::Capacity);
        }
        Ok(())
    }

    fn check_space(self, path: &Path, used: u64) -> Result<(), LedgerError> {
        let required = self
            .database_bytes
            .checked_sub(used)
            .and_then(|growth| growth.checked_add(self.spare_bytes.get()))
            .ok_or(LedgerError::Capacity)?;
        let dir = path.parent().ok_or(LedgerError::Storage)?;
        if fs2::available_space(dir).map_err(storage)? < required {
            return Err(LedgerError::Capacity);
        }
        Ok(())
    }

    pub(super) fn check_admission(self, db: &Connection) -> Result<(), LedgerError> {
        let path = Path::new(db.path().ok_or(LedgerError::Storage)?);
        offline::standalone(path)?;
        let used = validate_file(path)?.len();
        offline::check_size(db, used)?;
        if used > self.admission_bytes {
            return Err(LedgerError::Capacity);
        }
        self.check_space(path, used)
    }

    // Admission and catalog mutations pay this check before commit.
    // Count even late terminal upgrades. Do not infer progress from wall time.
    pub(super) fn check_pages(self, db: &Connection, records: u32) -> Result<(), LedgerError> {
        let used = offline::page_bytes(db)?;
        if used > self.admission_bytes {
            return Err(LedgerError::Capacity);
        }
        let page: u32 = db
            .pragma_query_value(None, "page_size", |r| r.get(0))
            .map_err(storage)?;
        let ceiling: u32 = db
            .pragma_query_value(None, "max_page_count", |r| r.get(0))
            .map_err(storage)?;
        let page = u64::from(page);
        let free = u64::from(ceiling)
            .checked_sub(used / page)
            .ok_or(LedgerError::Capacity)?;

        // Schema 9 UTF-8 event cell: 32 ID bytes, <=56 bytes of codes,
        // <=21 bytes of integers plus record header and B-tree framing fit
        // in 128 bytes. Model one-third occupancy plus two split pages.
        // Tiny pages may use overflow. This is a sizing policy, not a
        // physical guarantee against fragmentation, IO errors or disk pressure.
        let per_event = if page < 1024 { 1024 } else { 3 * 128 };
        let slots = free.saturating_sub(2) * page / per_event;
        // At most nine more appends per identity. Avoid walking history
        // when even the all-reserved upper bound fits (record limit is u32).
        if slots >= u64::from(records) * 9 {
            return Ok(());
        }
        let remaining: i64 = db
            .query_row(REMAINING_EVENTS, [], |r| r.get(0))
            .map_err(storage)?;
        if u64::try_from(remaining).map_err(storage)? > slots {
            return Err(LedgerError::Capacity);
        }
        Ok(())
    }
}

// Schema 9 monotone paths. A reservation can add claim + dispatch evidence,
// queued + running, cancellation, terminal status + result + expiry and one
// independently observed exit code. Uncertain can reach dispatched only
// through a worker observation. Skipped ranks and duplicates cost no rows.
// Revisit alongside any new transition, event column or index.
const REMAINING_EVENTS: &str = "
    SELECT coalesce(sum(CASE
        WHEN e.rank IS NULL THEN 9
        WHEN state IN ('expired_before_dispatch','capacity_exhausted','capacity_or_admission') THEN 0
        WHEN state='reserved' AND (become_requested OR context_requested) THEN 1
        WHEN state='reserved' THEN 9
        WHEN state='dispatching' THEN 8
        WHEN state IN ('uncertain','dispatched') THEN 7 - e.rank - cancel_requested
        WHEN state IN ('succeeded','failed','cancelled','timed_out','unknown')
            THEN 6 - e.rank + (legacy_exit_code IS NULL)
        ELSE 9 END), 0)
    FROM request_current c LEFT JOIN worker_evidence_kinds e ON e.code=c.worker_evidence";

#[cfg(target_os = "linux")]
mod native_linux;
#[cfg(target_os = "linux")]
pub use native_linux::{
    CompletedLinuxExecution, LinuxExecution, LinuxRecovery, LinuxRuntimeError, LinuxTreeSlot,
};

pub(super) fn image_digest(
    path: &Path,
    bytes: u64,
    limit: u64,
) -> Result<Sha256Digest, LedgerError> {
    let file = fs::File::open(path).map_err(storage)?;
    let mut source = file.take(bytes.checked_add(1).ok_or(LedgerError::Capacity)?);
    let mut hash = Sha256::new();
    let mut buffer = [0; 16 * 1024];
    let mut total = 0;
    loop {
        let count = source.read(&mut buffer).map_err(storage)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
        total += count as u64;
    }
    if total != bytes || offline::check_image(path, limit)? != bytes {
        return Err(LedgerError::Storage);
    }
    Ok(Sha256Digest::from_bytes(hash.finalize().into()))
}
