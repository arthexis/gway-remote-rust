//! Verify the Python 7 common writer and its payload-free ownership projection.
use super::{Connection, LedgerError, NodeId, RequestId, is_periodic_id, require_trigger, storage};
use std::num::NonZeroU32;

pub(super) const HEALTH_OWNERS: &str =
    "SELECT owner.request_id,owner.node,receipt.slot,owner.principal,owner.kind
     FROM gateway_request_id_ownership AS owner
     LEFT JOIN periodic_health_receipts AS receipt ON receipt.request_id=owner.request_id
     WHERE owner.kind IN ('periodic','probe') ORDER BY owner.request_id LIMIT ?1";

pub(super) struct PeriodicScope {
    pub(super) nodes: Vec<NodeId>,
    pub(super) legacy_boundary: Option<u64>,
}

impl PeriodicScope {
    pub(super) fn protects(&self, id: RequestId) -> bool {
        self.nodes.iter().any(|node| is_periodic_id(node, id))
    }
}

pub(super) fn validate(
    db: &Connection,
    token: RequestId,
    limit: NonZeroU32,
) -> Result<PeriodicScope, LedgerError> {
    verify_writer(db)?;
    let frozen: bool = db
        .query_row(
            "SELECT count(*)=1 AND coalesce(sum(singleton=1 AND token=?1),0)=1
             FROM request_cutover_fence",
            [token.to_string()],
            |row| row.get(0),
        )
        .map_err(|_| LedgerError::InvalidSchema)?;
    if !frozen {
        return Err(LedgerError::BindingMismatch);
    }

    let raw: String = singleton(db, "SELECT nodes FROM gateway_periodic_inventory")?;
    let nodes: Vec<NodeId> = serde_json::from_str(&raw).map_err(|_| LedgerError::InvalidSchema)?;
    if nodes.is_empty() || nodes.len() > 32 || nodes.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(LedgerError::InvalidSchema);
    }
    let legacy_boundary: Option<i64> = singleton(
        db,
        "SELECT first_possible_retained_slot FROM gateway_periodic_legacy_boundary",
    )?;
    if legacy_boundary.is_some_and(|slot| !(0..1 << 48).contains(&slot)) {
        return Err(LedgerError::InvalidSchema);
    }

    let legacy_boundary = legacy_boundary
        .map(u64::try_from)
        .transpose()
        .map_err(|_| LedgerError::InvalidSchema)?;

    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM (SELECT 1 FROM gateway_request_id_ownership LIMIT ?1)",
            [i64::from(limit.get()) + 1],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if count > i64::from(limit.get()) {
        return Err(LedgerError::Capacity);
    }

    // Current claims and registry must agree in both directions. A receipt
    // missing from the current tables is permitted only for a retired timer ID.
    let inconsistent: bool = db
        .query_row(
            "WITH live(request_id,kind,node,principal) AS (
                SELECT request_id,'ordinary',node,principal FROM requests
                UNION ALL SELECT request_id,'periodic',node,NULL FROM periodic_health_receipts
                UNION ALL SELECT request_id,'probe','gway-001',principal FROM health_probe_requests
             )
             SELECT EXISTS(
                SELECT 1 FROM live LEFT JOIN gateway_request_id_ownership AS owner USING(request_id)
                WHERE owner.kind IS NOT live.kind OR owner.node IS NOT live.node
                   OR owner.principal IS NOT live.principal OR owner.retired IS NOT 0
             ) OR EXISTS (
                SELECT 1 FROM gateway_request_id_ownership AS owner
                LEFT JOIN live USING(request_id)
                WHERE length(owner.request_id)<>32 OR length(owner.node)>63
                   OR length(owner.principal)>256
                   OR owner.kind NOT IN ('ordinary','periodic','probe')
                   OR owner.retired NOT IN (0,1)
                   OR (owner.kind='periodic' AND owner.principal IS NOT NULL)
                   OR (live.kind IS NULL AND (owner.kind<>'periodic' OR owner.retired<>1
                       OR NOT EXISTS (
                           SELECT 1 FROM periodic_health_clock
                           WHERE slot>=2016 AND substr(owner.request_id,1,12)<printf('%012x',slot-2016)
                       )))
             )",
            [],
            |row| row.get(0),
        )
        .map_err(|_| LedgerError::InvalidSchema)?;
    if inconsistent {
        return Err(LedgerError::BindingMismatch);
    }
    Ok(PeriodicScope {
        nodes,
        legacy_boundary,
    })
}

fn singleton<T: rusqlite::types::FromSql>(db: &Connection, sql: &str) -> Result<T, LedgerError> {
    let mut query = db.prepare(sql).map_err(|_| LedgerError::InvalidSchema)?;
    query
        .query_one([], |row| row.get(0))
        .map_err(|_| LedgerError::InvalidSchema)
}

fn verify_writer(db: &Connection) -> Result<(), LedgerError> {
    for (table, kind, node, principal) in [
        ("requests", "ordinary", "NEW.node", "NEW.principal"),
        ("periodic_health_receipts", "periodic", "NEW.node", "NULL"),
        (
            "health_probe_requests",
            "probe",
            "'gway-001'",
            "NEW.principal",
        ),
    ] {
        let name = format!("{table}_record_gateway_owner");
        require_trigger(
            db,
            &name,
            &format!("CREATE TRIGGER {name} AFTER INSERT ON {table} BEGIN
                INSERT INTO gateway_request_id_ownership(request_id,kind,node,principal) VALUES (NEW.request_id,'{kind}',{node},{principal});
                END"),
        )?;
    }
    require_trigger(db, "request_cutover_target_requires_hold",
        "CREATE TRIGGER request_cutover_target_requires_hold BEFORE INSERT ON request_cutover_target
         WHEN NOT EXISTS (SELECT 1 FROM request_cutover_fence)
         BEGIN SELECT RAISE(ABORT, 'gateway cutover hold required'); END")?;
    for table in [
        "gateway_periodic_inventory",
        "gateway_periodic_legacy_boundary",
        "request_cutover_fence",
        "request_cutover_target",
    ] {
        for op in ["UPDATE", "DELETE"] {
            let name = format!("{table}_no_{}", op.to_ascii_lowercase());
            require_trigger(
                db,
                &name,
                &format!(
                    "CREATE TRIGGER {name}
                BEFORE {op} ON {table}
                BEGIN SELECT RAISE(ABORT, 'gateway cutover evidence is permanent'); END"
                ),
            )?;
        }
        let name = format!("{table}_no_replace");
        require_trigger(
            db,
            &name,
            &format!(
                "CREATE TRIGGER {name} BEFORE INSERT ON {table}
            WHEN EXISTS (SELECT 1 FROM {table})
            BEGIN SELECT RAISE(ABORT, 'gateway cutover evidence is permanent'); END"
            ),
        )?;
    }
    for op in ["UPDATE", "DELETE"] {
        let name = format!("request_cutover_hold_{}", op.to_ascii_lowercase());
        require_trigger(
            db,
            &name,
            &format!(
                "CREATE TRIGGER {name} BEFORE {op} ON request_admission_gate
                WHEN EXISTS (SELECT 1 FROM request_cutover_fence)
                BEGIN SELECT RAISE(ABORT, 'verified gateway cutover required'); END"
            ),
        )?;
    }
    require_trigger(
        db,
        "request_cutover_hold_replace",
        "CREATE TRIGGER request_cutover_hold_replace BEFORE INSERT ON request_admission_gate
         WHEN EXISTS (SELECT 1 FROM request_cutover_fence)
         BEGIN SELECT RAISE(ABORT, 'verified gateway cutover required'); END",
    )?;
    require_trigger(
        db,
        "periodic_record_retirement",
        "CREATE TRIGGER periodic_record_retirement AFTER DELETE ON periodic_health_receipts
         BEGIN
            SELECT CASE WHEN NOT EXISTS (
                SELECT 1 FROM periodic_health_clock WHERE slot-OLD.slot>2016
            ) THEN RAISE(ABORT, 'periodic receipt inside retention') END;
            UPDATE gateway_request_id_ownership SET retired=1
            WHERE request_id=OLD.request_id AND kind='periodic' AND node=OLD.node;
            SELECT CASE WHEN changes()<>1 THEN RAISE(ABORT, 'periodic ownership missing') END;
         END",
    )?;
    require_trigger(
        db,
        "gateway_request_owner_no_replace",
        "CREATE TRIGGER gateway_request_owner_no_replace BEFORE INSERT ON gateway_request_id_ownership
         WHEN EXISTS (SELECT 1 FROM gateway_request_id_ownership WHERE request_id=NEW.request_id)
         BEGIN SELECT RAISE(ABORT, 'gateway request ID already owned'); END",
    )?;
    require_trigger(
        db,
        "gateway_request_owner_no_delete",
        "CREATE TRIGGER gateway_request_owner_no_delete BEFORE DELETE ON gateway_request_id_ownership
         BEGIN SELECT RAISE(ABORT, 'gateway request ownership is permanent'); END",
    )?;
    require_trigger(
        db,
        "gateway_request_owner_no_update",
        "CREATE TRIGGER gateway_request_owner_no_update BEFORE UPDATE ON gateway_request_id_ownership
         WHEN NEW.request_id IS NOT OLD.request_id OR NEW.kind IS NOT OLD.kind
          OR NEW.node IS NOT OLD.node OR NEW.principal IS NOT OLD.principal
          OR OLD.kind <> 'periodic' OR OLD.retired <> 0 OR NEW.retired <> 1
          OR EXISTS (SELECT 1 FROM periodic_health_receipts WHERE request_id=OLD.request_id)
          OR EXISTS (SELECT 1 FROM request_admission_gate)
         BEGIN SELECT RAISE(ABORT, 'gateway request ownership is permanent'); END",
    )
}
