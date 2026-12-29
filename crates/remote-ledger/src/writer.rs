//! Installation-level writer lifecycle. This is a process ownership lock,
//! not an operator approval, device reservation, or wrapper for sudo.
use super::*;
use std::{ffi::OsStr, fs::TryLockError, num::NonZeroU32};

const LOCK_NAME: &str = ".remote-ledger-writer.lock";
const MAX_RECOVERY_PAGE: u32 = 256;

/// Hold this session from before accepting a mutation until all dispatch
/// tasks have stopped. The database closes before the lock is released.
/// A persistent empty lock file is not evidence of a living process.
pub struct WriterSession {
    ledger: Ledger,
    _lease: fs::File,
}

impl WriterSession {
    pub fn create_new(path: &Path, record_limit: NonZeroU32) -> Result<Self, LedgerError> {
        let lease = acquire(path)?;
        let mut ledger = Ledger::create_new(path)?;
        ledger.record_limit = Some(record_limit);
        Ok(Self {
            ledger,
            _lease: lease,
        })
    }

    pub fn open_existing(path: &Path, record_limit: NonZeroU32) -> Result<Self, LedgerError> {
        // Do not accidentally initialize missing databases in recovery.
        if !fs::symlink_metadata(path).map_err(storage)?.is_file() {
            return Err(LedgerError::Storage);
        }
        let lease = acquire(path)?;
        let mut ledger = Ledger::open_existing(path)?;
        ledger.record_limit = Some(record_limit);
        Ok(Self {
            ledger,
            _lease: lease,
        })
    }

    pub fn get(&self, id: RequestId) -> Result<Option<RequestSnapshot>, LedgerError> {
        self.ledger.get(id)
    }

    pub fn reserve(
        &mut self,
        binding: &RequestBinding,
        now: i64,
        expires: i64,
    ) -> Result<ReserveOutcome, LedgerError> {
        self.ledger.reserve(binding, now, expires)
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
            let mut statement = tx
                .prepare(
                    "SELECT request_id FROM requests
                 WHERE state IN ('reserved','dispatching','uncertain','dispatched')
                   AND (?1 IS NULL OR request_id > ?1)
                 ORDER BY request_id LIMIT ?2",
                )
                .map_err(storage)?;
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

fn acquire(path: &Path) -> Result<fs::File, LedgerError> {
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
    let file = match options.open(&lock) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            // Trusted installation directory; never follow a preexisting
            // symlink or replace/unlink a lock file, including on restart.
            validate_lock(&fs::symlink_metadata(&lock).map_err(storage)?)?;
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&lock)
                .map_err(storage)?
        }
        Err(error) => return Err(storage(error)),
    };
    validate_lock(&file.metadata().map_err(storage)?)?;
    file.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => LedgerError::WriterBusy,
        TryLockError::Error(_) => LedgerError::Storage,
    })?;
    Ok(file)
}

fn validate_lock(metadata: &fs::Metadata) -> Result<(), LedgerError> {
    if !metadata.is_file() {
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
