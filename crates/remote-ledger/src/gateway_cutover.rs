//! Durable admission state for the laboratory common writer.
use super::{Connection, ExecutionBackend, LedgerError, RequestBinding, WriterSession, storage};
use remote_protocol::{NodeId, RequestId};
use rusqlite::OptionalExtension;

pub(super) fn stage(db: &Connection, fence: RequestId) -> Result<(), LedgerError> {
    db.execute(
        "INSERT INTO gateway_cutover VALUES (1,?1,NULL,'staged')",
        [fence.to_string()],
    )
    .map_err(storage)?;
    Ok(())
}

struct Cutover {
    fence: String,
    phase: String,
    pilot: Option<String>,
}

fn current(db: &Connection) -> Result<Option<Cutover>, LedgerError> {
    db.query_row(
        "SELECT fence,phase,pilot FROM gateway_cutover WHERE singleton=1",
        [],
        |row| {
            Ok(Cutover {
                fence: row.get(0)?,
                phase: row.get(1)?,
                pilot: row.get(2)?,
            })
        },
    )
    .optional()
    .map_err(storage)
}

pub(super) fn verify_release(
    writer: &WriterSession,
    fence: RequestId,
    nodes: &[NodeId],
    pilot: &NodeId,
) -> Result<(), LedgerError> {
    if !writer.gateway {
        return Err(LedgerError::WrongLedger);
    }
    let db = &writer.ledger.db;
    let cutover = current(db)?.ok_or(LedgerError::InvalidTransition)?;
    if cutover.fence != fence.to_string()
        || super::gateway_health::periodic_scope(db)? != nodes
        || nodes.binary_search(pilot).is_ok()
        || nodes.iter().all(|node| node.as_str() != "gway-001")
    {
        return Err(LedgerError::BindingMismatch);
    }
    match cutover.phase.as_str() {
        "staged" => Ok(()),
        "active" if cutover.pilot.as_deref() == Some(pilot.as_str()) => Ok(()),
        _ => Err(LedgerError::InvalidTransition),
    }
}

pub(super) fn release(
    writer: &mut WriterSession,
    fence: RequestId,
    pilot: &NodeId,
) -> Result<(), LedgerError> {
    writer
        .ledger
        .db
        .execute(
            "UPDATE gateway_cutover SET phase='active',pilot=?1 WHERE fence=?2 AND phase='staged'",
            [pilot.as_str(), &fence.to_string()],
        )
        .map_err(storage)?;
    Ok(())
}

impl WriterSession {
    /// Stop first admissions to Rust after the serving process has quiesced
    /// its senders. The original Python source stays frozen. The common writer
    /// retains all claims, including Rust claims that still need observations.
    pub fn rollback_gateway_to_python(&mut self) -> Result<(), LedgerError> {
        if !self.gateway {
            return Err(LedgerError::WrongLedger);
        }
        let db = &self.ledger.db;
        let cutover = current(db)?.ok_or(LedgerError::InvalidTransition)?;
        match cutover.phase.as_str() {
            "active" => {
                db.execute(
                    "UPDATE gateway_cutover SET phase='python_only' WHERE phase='active'",
                    [],
                )
                .map_err(storage)?;
                Ok(())
            }
            "python_only" => Ok(()),
            _ => Err(LedgerError::InvalidTransition),
        }
    }
}

pub(super) fn admit(
    db: &Connection,
    node: &NodeId,
    backend: ExecutionBackend,
) -> Result<(), LedgerError> {
    let Some(cutover) = current(db)? else {
        return Ok(());
    };
    if cutover.phase == "staged" {
        return Err(LedgerError::InvalidTransition);
    }
    match backend {
        ExecutionBackend::Rust
            if cutover.phase == "active" && cutover.pilot.as_deref() == Some(node.as_str()) =>
        {
            Ok(())
        }
        ExecutionBackend::Python
            if super::gateway_health::periodic_scope(db)?
                .binary_search(node)
                .is_ok() =>
        {
            Ok(())
        }
        _ => Err(LedgerError::BindingMismatch),
    }
}

pub(super) fn check_local_claim(
    db: &Connection,
    binding: &RequestBinding,
) -> Result<(), LedgerError> {
    if current(db)?.is_none() {
        return Ok(());
    }
    admit(db, binding.owner().node(), ExecutionBackend::Rust)?;
    let routed: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM gateway_routes WHERE request_id=?1 AND backend='rust' AND principal=?2 AND node=?3)",
        [binding.owner().request_id().to_string(), binding.owner().principal().to_string(), binding.owner().node().to_string()],
        |row| row.get(0),
    ).map_err(storage)?;
    if !routed {
        return Err(LedgerError::BindingMismatch);
    }
    Ok(())
}

pub(super) fn verify_route_count(db: &Connection) -> Result<(), LedgerError> {
    let valid: bool = db.query_row(
        "SELECT count=(SELECT count(*) FROM gateway_routes)+(SELECT count(*) FROM gateway_health_routes)
         FROM gateway_route_count WHERE singleton=1",
        [],
        |row| row.get(0),
    ).map_err(storage)?;
    if !valid {
        return Err(LedgerError::InvalidSchema);
    }
    Ok(())
}
