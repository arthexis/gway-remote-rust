//! Guarded projection of the Python gateway's retained request ownership.
use super::{
    Connection, HistoricalPythonOwner, LedgerError, OpenFlags, WriterByteBudget, WriterSession,
    gateway_dispatch::{ownership_rows, require_exact_history},
    offline, storage,
};
use remote_protocol::RequestId;
use rusqlite::ErrorCode;
use std::{num::NonZeroU32, path::Path, time::Duration};

/// Holds a SQLite write lock on the existing Python authority for the whole
/// projection and import. It never writes authority rows or releases the
/// independently installed Python admission fence.
pub struct FrozenPythonHistory {
    source: Connection,
    owners: Vec<HistoricalPythonOwner>,
}

impl FrozenPythonHistory {
    /// Require the fence already installed by the trusted Python operator.
    /// The caller selects the protected, stationary gateway authority.
    /// This reader supports the reviewed Python gateway-requests revision 6.
    pub fn open(path: &Path, fence: RequestId, limit: NonZeroU32) -> Result<Self, LedgerError> {
        offline::check_image(path, u64::MAX)?;
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let source = Connection::open_with_flags(path, flags).map_err(storage)?;
        source.busy_timeout(Duration::ZERO).map_err(storage)?;
        source
            .execute_batch("PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;")
            .map_err(storage)?;
        source.execute_batch("BEGIN IMMEDIATE").map_err(|error| {
            match error.sqlite_error_code() {
                Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
                    LedgerError::WriterBusy
                }
                _ => LedgerError::Storage,
            }
        })?;
        source
            .pragma_update(None, "query_only", true)
            .map_err(storage)?;
        let schema: bool = source
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM gway_exec_schema_stamp,pragma_schema_version
              WHERE namespace='gateway_requests' AND revision=6 AND cookie=schema_version)
              AND (SELECT count(*) FROM sqlite_schema WHERE type='table'
                   AND name IN ('requests','request_admission_gate'))=2
              AND (SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND tbl_name='requests'
                   AND name IN ('request_admission_closed','request_dispatch_closed'))=2",
                [],
                |row| row.get(0),
            )
            .map_err(|_| LedgerError::InvalidSchema)?;
        if !schema {
            return Err(LedgerError::InvalidSchema);
        }
        let frozen: bool = source
            .query_row(
                "SELECT count(*)=1 AND coalesce(sum(singleton=1 AND token=?1),0)=1
              FROM request_admission_gate",
                [fence.to_string()],
                |row| row.get(0),
            )
            .map_err(|_| LedgerError::InvalidSchema)?;
        if !frozen {
            return Err(LedgerError::BindingMismatch);
        }
        let owners = ownership_rows(
            &source,
            "SELECT request_id,principal,node FROM requests ORDER BY request_id LIMIT ?1",
            limit,
        )?;
        Ok(Self { source, owners })
    }

    pub fn owners(&self) -> &[HistoricalPythonOwner] {
        &self.owners
    }

    /// Compare exact tuples, then initialize and validate the destination
    /// while the source write lock is held. This does not activate routing.
    pub fn create_gateway(
        &self,
        destination: &Path,
        limit: NonZeroU32,
        expected: &[HistoricalPythonOwner],
    ) -> Result<WriterSession, LedgerError> {
        self.verify(expected)?;
        WriterSession::create_gateway(destination, limit, &self.owners)
    }

    pub fn create_bounded_gateway(
        &self,
        destination: &Path,
        limit: NonZeroU32,
        budget: WriterByteBudget,
        expected: &[HistoricalPythonOwner],
    ) -> Result<WriterSession, LedgerError> {
        self.verify(expected)?;
        WriterSession::create_bounded_gateway(destination, limit, budget, &self.owners)
    }

    fn verify(&self, expected: &[HistoricalPythonOwner]) -> Result<(), LedgerError> {
        if self.source.is_autocommit() {
            return Err(LedgerError::InvalidTransition);
        }
        require_exact_history(&self.owners, expected)
    }
}
