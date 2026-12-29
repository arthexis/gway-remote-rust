//! Guarded projection of the Python gateway's retained request ownership.
use super::{
    Connection, HistoricalPythonOwner, LedgerError, OpenFlags, PythonHealthKind, PythonHealthOwner,
    WriterByteBudget, WriterSession,
    gateway_dispatch::{ownership_rows, require_exact_history},
    gateway_health::{is_periodic_id, periodic_id_at},
    offline, storage,
};
use remote_protocol::{NodeId, RequestId};
use rusqlite::ErrorCode;
use std::{num::NonZeroU32, path::Path, time::Duration};

/// Holds a SQLite write lock on the existing Python authority for the whole
/// projection and import. It never writes authority rows or releases the
/// independently installed Python admission fence.
pub struct FrozenPythonHistory {
    source: Connection,
    owners: Vec<HistoricalPythonOwner>,
    health: Vec<PythonHealthOwner>,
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
                   AND name IN ('requests','request_admission_gate','periodic_health_receipts','health_probe_requests'))=4
              AND (SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND tbl_name='requests'
                   AND name IN ('request_admission_closed','request_dispatch_closed'))=2
              AND EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger'
                  AND tbl_name='periodic_health_receipts' AND name='periodic_admission_closed')",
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
        verify_admission_fences(&source)?;
        let owners = ownership_rows(
            &source,
            "SELECT request_id,principal,node FROM requests ORDER BY request_id LIMIT ?1",
            limit,
        )?;
        let health = read_health(&source, limit, owners.len())?;
        if owners
            .iter()
            .any(|owner| is_periodic_id(&owner.node, owner.request_id))
            || health.iter().any(|owner| {
                owners
                    .binary_search_by_key(&owner.request_id, |row| row.request_id)
                    .is_ok()
            })
        {
            return Err(LedgerError::BindingMismatch);
        }
        Ok(Self {
            source,
            owners,
            health,
        })
    }

    pub fn owners(&self) -> &[HistoricalPythonOwner] {
        &self.owners
    }

    pub fn health_owners(&self) -> &[PythonHealthOwner] {
        &self.health
    }

    /// Compare exact tuples, then initialize and validate the destination
    /// while the source write lock is held. This does not activate routing.
    pub fn create_gateway(
        &self,
        destination: &Path,
        limit: NonZeroU32,
        expected: &[HistoricalPythonOwner],
        health: &[PythonHealthOwner],
        periodic_nodes: &[NodeId],
    ) -> Result<WriterSession, LedgerError> {
        self.verify(expected, health)?;
        WriterSession::create_from_python_snapshot(
            destination,
            limit,
            None,
            &self.owners,
            &self.health,
            periodic_nodes,
        )
    }

    pub fn create_bounded_gateway(
        &self,
        destination: &Path,
        limit: NonZeroU32,
        budget: WriterByteBudget,
        expected: &[HistoricalPythonOwner],
        health: &[PythonHealthOwner],
        periodic_nodes: &[NodeId],
    ) -> Result<WriterSession, LedgerError> {
        self.verify(expected, health)?;
        WriterSession::create_from_python_snapshot(
            destination,
            limit,
            Some(budget),
            &self.owners,
            &self.health,
            periodic_nodes,
        )
    }

    fn verify(
        &self,
        expected: &[HistoricalPythonOwner],
        health: &[PythonHealthOwner],
    ) -> Result<(), LedgerError> {
        if self.source.is_autocommit() {
            return Err(LedgerError::InvalidTransition);
        }
        require_exact_history(&self.owners, expected)?;
        if self.health.len() != health.len() {
            return Err(LedgerError::BindingMismatch);
        }
        let mut ordered = health.iter().collect::<Vec<_>>();
        ordered.sort_unstable();
        if self.health.iter().ne(ordered) {
            return Err(LedgerError::BindingMismatch);
        }
        Ok(())
    }
}

fn verify_admission_fences(db: &Connection) -> Result<(), LedgerError> {
    let gate = "EXISTS (SELECT 1 FROM request_admission_gate)";
    let dispatch = format!("OLD.state='reserved' AND NEW.state='dispatching' AND {gate}");
    for (name, operation, condition, message) in [
        (
            "request_admission_closed",
            "INSERT ON requests",
            gate,
            "gateway admission closed",
        ),
        (
            "request_dispatch_closed",
            "UPDATE OF state ON requests",
            dispatch.as_str(),
            "gateway dispatch closed",
        ),
        (
            "periodic_admission_closed",
            "INSERT ON periodic_health_receipts",
            gate,
            "periodic admission closed",
        ),
        (
            "health_probe_admission_closed",
            "INSERT ON health_probe_requests",
            gate,
            "gateway health admission closed",
        ),
        (
            "periodic_history_retention_closed",
            "DELETE ON periodic_health_receipts",
            gate,
            "gateway health admission closed",
        ),
    ] {
        let sql: String = db
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name=?1",
                [name],
                |row| row.get(0),
            )
            .map_err(|_| LedgerError::InvalidSchema)?;
        let expected = format!(
            "CREATE TRIGGER {name} BEFORE {operation}
            WHEN {condition} BEGIN SELECT RAISE(ABORT, '{message}'); END"
        );
        if sql
            .trim_end_matches(';')
            .split_ascii_whitespace()
            .ne(expected.split_ascii_whitespace())
        {
            return Err(LedgerError::InvalidSchema);
        }
    }
    Ok(())
}

fn read_health(
    db: &Connection,
    limit: NonZeroU32,
    ordinary_rows: usize,
) -> Result<Vec<PythonHealthOwner>, LedgerError> {
    let remaining = limit.get() as usize - ordinary_rows;
    let mut query = db
        .prepare(
            "SELECT request_id,node,slot,principal FROM (
            SELECT request_id,node,slot,NULL AS principal FROM periodic_health_receipts
            UNION ALL
            SELECT request_id,'gway-001' AS node,NULL AS slot,principal FROM health_probe_requests
         ) ORDER BY request_id LIMIT ?1",
        )
        .map_err(storage)?;
    let mut rows = query.query([remaining as i64 + 1]).map_err(storage)?;
    let mut owners = Vec::<PythonHealthOwner>::new();
    while let Some(row) = rows.next().map_err(storage)? {
        if owners.len() >= remaining {
            return Err(LedgerError::Capacity);
        }
        let id: RequestId = row
            .get::<_, String>(0)
            .map_err(storage)?
            .parse()
            .map_err(|_| LedgerError::BindingMismatch)?;
        let node: NodeId = row
            .get::<_, String>(1)
            .map_err(storage)?
            .parse()
            .map_err(|_| LedgerError::BindingMismatch)?;
        let slot = row
            .get::<_, Option<i64>>(2)
            .map_err(storage)?
            .map(u64::try_from)
            .transpose()
            .map_err(|_| LedgerError::BindingMismatch)?;
        let kind = match (slot, row.get::<_, Option<String>>(3).map_err(storage)?) {
            (Some(slot), None) if periodic_id_at(&node, slot, id) => PythonHealthKind::Periodic,
            (None, Some(principal)) if !is_periodic_id(&node, id) => PythonHealthKind::Probe(
                principal
                    .parse()
                    .map_err(|_| LedgerError::BindingMismatch)?,
            ),
            _ => return Err(LedgerError::BindingMismatch),
        };
        if owners.last().is_some_and(|prior| prior.request_id >= id) {
            return Err(LedgerError::BindingMismatch);
        }
        owners.push(PythonHealthOwner {
            request_id: id,
            node,
            kind,
        });
    }
    Ok(owners)
}
