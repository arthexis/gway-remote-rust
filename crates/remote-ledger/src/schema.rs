//! Exact schema contract and immutable reference data for the append-only ledger.
use super::{Connection, LedgerError, storage};
use rusqlite::types::Value;

const DDL: &str = include_str!("schema.sql");
const RESOURCE_DDL: &str = include_str!("schema_resources.sql");
const OUTPUT_DDL: &str = include_str!("schema_output.sql");

pub(super) fn initialize(db: &Connection) -> Result<(), LedgerError> {
    db.execute_batch(DDL).map_err(storage)?;
    db.execute_batch(OUTPUT_DDL).map_err(storage)
}

pub(super) fn initialize_resources(db: &Connection) -> Result<(), LedgerError> {
    db.execute_batch(RESOURCE_DDL).map_err(storage)
}

fn rows(db: &Connection, sql: &str) -> Result<Vec<Vec<Value>>, LedgerError> {
    let invalid = |_| LedgerError::InvalidSchema;
    let mut statement = db.prepare(sql).map_err(invalid)?;
    let count = statement.column_count();
    let rows = statement
        .query_map([], |row| {
            (0..count)
                .map(|i| row.get::<_, Value>(i))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(invalid)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(invalid)
}

/// Compare the exact objects produced by our own DDL and reference seed data
/// with the existing store; no triggers/constraints/views may silently change
/// under an intact SQLite header. The reference DB is disposable RAM only.
/// Full foreign-key verification happens once at startup, not each poll.
pub(super) fn validate(
    db: &Connection,
    native_output: bool,
    native_resources: bool,
    native_catalog: bool,
) -> Result<(), LedgerError> {
    let reference = Connection::open_in_memory().map_err(storage)?;
    reference
        .pragma_update(None, "foreign_keys", true)
        .map_err(storage)?;
    if native_output {
        initialize(&reference)?;
    } else {
        reference.execute_batch(DDL).map_err(storage)?;
    }
    if native_resources {
        initialize_resources(&reference)?;
    }
    if native_catalog {
        super::catalog::initialize(&reference)?;
    }
    for query in [
        "SELECT type,name,tbl_name,sql FROM sqlite_schema WHERE substr(name,1,7) <> 'sqlite_' ORDER BY type,name",
        "SELECT code FROM request_kinds ORDER BY code",
        "SELECT code FROM request_states ORDER BY code",
        "SELECT code,rank FROM worker_evidence_kinds ORDER BY code",
        "SELECT code FROM event_origins ORDER BY code",
        "SELECT profile_id,profile,wire_version,runtime_seconds,wire_memory_bytes,effective_memory_bytes FROM profile_definitions ORDER BY profile_id",
    ] {
        if rows(db, query)? != rows(&reference, query)? {
            return Err(LedgerError::InvalidSchema);
        }
    }
    let mut stmt = db
        .prepare("PRAGMA foreign_key_check")
        .map_err(|_| LedgerError::InvalidSchema)?;
    if stmt.exists([]).map_err(|_| LedgerError::InvalidSchema)? {
        return Err(LedgerError::InvalidSchema);
    }
    // The immutable request and first event are committed in one transaction.
    // A missing initial event is corruption, never equivalent to a missing ID.
    let invalid: bool=db.query_row(
        "SELECT EXISTS(SELECT 1 FROM requests r WHERE NOT EXISTS(SELECT 1 FROM request_events e WHERE e.request_id=r.request_id AND e.event_no=1))
            OR EXISTS(SELECT 1 FROM requests r WHERE NOT EXISTS(SELECT 1 FROM request_payloads p WHERE p.request_id=r.request_id))
            OR EXISTS(SELECT 1 FROM requests r JOIN request_payloads p ON p.request_id=r.request_id
                     WHERE r.context_requested IS NOT (p.context_json IS NOT NULL)
                     OR (p.context_json IS NOT NULL AND (r.kind='deployment' OR length(CAST(p.context_json AS BLOB)) NOT BETWEEN 3 AND 8192)))
            OR EXISTS(SELECT 1 FROM request_events GROUP BY request_id HAVING MIN(event_no)<>1 OR MAX(event_no)<>COUNT(*))
            OR EXISTS(
                SELECT 1 FROM request_events e JOIN requests r ON e.request_id=r.request_id
                LEFT JOIN request_events prior ON prior.request_id=e.request_id AND prior.event_no=e.event_no-1
                WHERE e.observed_at<r.created_at
                   OR ((r.become_requested=1 OR r.context_requested=1) AND e.state NOT IN ('reserved','expired_before_dispatch'))
                   OR (e.legacy_exit_code IS NOT NULL AND (
                        e.event_no=1 OR r.kind='deployment'
                        OR typeof(e.legacy_exit_code)!='integer'
                        OR e.legacy_exit_code NOT BETWEEN -2147483648 AND 2147483647
                        OR e.worker_evidence NOT IN ('terminal_result','terminal_expired')
                        OR e.state NOT IN ('succeeded','failed','cancelled','timed_out','unknown')
                        OR (e.state='succeeded' AND e.legacy_exit_code!=0)))
                   OR (e.state='succeeded' AND e.worker_evidence='terminal_result' AND e.legacy_exit_code IS NOT 0)
                   OR (e.event_no=1 AND NOT ((e.origin='reservation' AND e.state='reserved'
                         AND e.worker_evidence='none' AND e.cancel_requested=0) OR e.origin='legacy_import'))
                   OR (e.event_no>1 AND (prior.request_id IS NULL OR e.origin IN ('reservation','legacy_import')
                         OR e.observed_at<prior.observed_at OR e.cancel_requested<prior.cancel_requested
                         OR (prior.legacy_exit_code IS NOT NULL AND e.legacy_exit_code IS NOT prior.legacy_exit_code)
                         OR (prior.legacy_exit_code IS NULL AND e.legacy_exit_code IS NOT NULL AND e.origin!='worker')
                         OR (SELECT rank FROM worker_evidence_kinds WHERE code=e.worker_evidence) <
                            (SELECT rank FROM worker_evidence_kinds WHERE code=prior.worker_evidence)
                         OR (prior.state IN ('succeeded','failed','cancelled','timed_out','unknown',
                             'expired_before_dispatch','capacity_exhausted','capacity_or_admission') AND prior.state<>e.state)
                         OR (prior.state=e.state AND prior.worker_evidence=e.worker_evidence
                             AND prior.cancel_requested=e.cancel_requested AND prior.legacy_exit_code IS e.legacy_exit_code)))
            )",
        [], |row| row.get(0)).map_err(|_| LedgerError::InvalidSchema)?;
    if invalid {
        return Err(LedgerError::InvalidSchema);
    }
    if native_catalog {
        super::catalog::validate_events(db)?;
    }
    if native_output {
        let invalid: bool = db
            .query_row(
                "SELECT (SELECT count(*) FROM linux_private_output)>32 OR EXISTS(
               SELECT 1 FROM linux_private_output p JOIN request_events e
                 ON e.request_id=p.request_id AND e.event_no=p.event_no
               WHERE e.worker_evidence!='terminal_result' OR p.expires_at<=e.observed_at)",
                [],
                |row| row.get(0),
            )
            .map_err(|_| LedgerError::InvalidSchema)?;
        if invalid {
            return Err(LedgerError::InvalidSchema);
        }
    }
    Ok(())
}
