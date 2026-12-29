//! Reserve the Python health namespaces in the same gateway writer.
use super::*;
use remote_auth::PrincipalId;
use remote_protocol::NodeId;

const PROBE_NODE: &str = "gway-001";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum PythonHealthKind {
    Periodic,
    Probe(PrincipalId),
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct PythonHealthOwner {
    pub request_id: RequestId,
    pub node: NodeId,
    pub kind: PythonHealthKind,
}

// Python derives these IDs from a 48-bit slot and the enrolled node. Protect
// the namespace even when the timer has not reserved that slot or pruned it.
pub(super) fn is_periodic_id(node: &NodeId, id: RequestId) -> bool {
    let bytes = id.as_bytes();
    let mut slot = [0; 8];
    slot[2..].copy_from_slice(&bytes[..6]);
    let slot = u64::from_be_bytes(slot);
    let hash = Sha256::digest(format!("gway-periodic-health-v1:{node}:{slot}"));
    bytes[6..] == hash[..10]
}

const MAX_PERIODIC_NODES: usize = 32;

pub(super) fn seed_periodic_scope(db: &Connection, nodes: &[NodeId]) -> Result<(), LedgerError> {
    let mut ordered = nodes.to_vec();
    ordered.sort_unstable();
    if ordered.len() > MAX_PERIODIC_NODES || ordered.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(LedgerError::BindingMismatch);
    }
    db.execute(
        "INSERT INTO gateway_periodic_scope VALUES (1,?1)",
        [serde_json::to_string(&ordered).map_err(storage)?],
    )
    .map_err(storage)?;
    Ok(())
}

pub(super) fn periodic_scope(db: &Connection) -> Result<Vec<NodeId>, LedgerError> {
    let raw: String = db
        .query_row(
            "SELECT nodes FROM gateway_periodic_scope WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .map_err(|_| LedgerError::InvalidSchema)?;
    let nodes: Vec<NodeId> = serde_json::from_str(&raw).map_err(|_| LedgerError::InvalidSchema)?;
    if nodes.len() > MAX_PERIODIC_NODES || nodes.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(LedgerError::InvalidSchema);
    }
    Ok(nodes)
}

pub(super) fn scoped_periodic_id(db: &Connection, id: RequestId) -> Result<bool, LedgerError> {
    Ok(periodic_scope(db)?
        .iter()
        .any(|node| is_periodic_id(node, id)))
}

pub(super) fn periodic_id_at(node: &NodeId, slot: u64, id: RequestId) -> bool {
    let mut stored_slot = [0; 8];
    stored_slot[2..].copy_from_slice(&id.as_bytes()[..6]);
    u64::from_be_bytes(stored_slot) == slot && is_periodic_id(node, id)
}

fn validate(owner: &PythonHealthOwner) -> Result<(), LedgerError> {
    let periodic = is_periodic_id(&owner.node, owner.request_id);
    match owner.kind {
        PythonHealthKind::Periodic if periodic => Ok(()),
        PythonHealthKind::Probe(_) if owner.node.as_str() == PROBE_NODE && !periodic => Ok(()),
        _ => Err(LedgerError::BindingMismatch),
    }
}

const INSERT_HEALTH: &str = "INSERT INTO gateway_health_routes VALUES (?1,?2,?3,?4)";

fn insert(
    db: &Connection,
    statement: &mut rusqlite::Statement<'_>,
    owner: &PythonHealthOwner,
) -> Result<(), LedgerError> {
    validate(owner)?;
    if matches!(owner.kind, PythonHealthKind::Probe(_)) && scoped_periodic_id(db, owner.request_id)?
    {
        return Err(LedgerError::BindingMismatch);
    }
    let (kind, principal) = match owner.kind {
        PythonHealthKind::Periodic => ("periodic", None),
        PythonHealthKind::Probe(p) => ("probe", Some(p.to_string())),
    };
    statement
        .execute(params![
            owner.request_id.to_string(),
            owner.node.as_str(),
            kind,
            principal
        ])
        .map_err(storage)?;
    Ok(())
}

pub(super) fn route_count(db: &Connection) -> Result<u32, LedgerError> {
    db.query_row(
        "SELECT count FROM gateway_route_count WHERE singleton=1",
        [],
        |row| row.get(0),
    )
    .map_err(storage)
}

pub(super) fn seed_health(
    db: &Connection,
    owners: &[PythonHealthOwner],
    limit: NonZeroU32,
) -> Result<(), LedgerError> {
    if owners.len() > (limit.get().saturating_sub(route_count(db)?)) as usize {
        return Err(LedgerError::Capacity);
    }
    let mut statement = db.prepare(INSERT_HEALTH).map_err(storage)?;
    for owner in owners {
        insert(db, &mut statement, owner)?;
    }
    for owner in owners {
        if health_owner(db, owner.request_id)?.as_ref() != Some(owner) {
            return Err(LedgerError::BindingMismatch);
        }
    }
    Ok(())
}

pub(super) fn health_owner(
    db: &Connection,
    id: RequestId,
) -> Result<Option<PythonHealthOwner>, LedgerError> {
    let row = db
        .query_row(
            "SELECT node,kind,principal FROM gateway_health_routes WHERE request_id=?1",
            [id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    let Some((node, kind, principal)) = row else {
        return Ok(None);
    };
    let node = node.parse().map_err(|_| LedgerError::InvalidSchema)?;
    let kind = match (kind.as_str(), principal) {
        ("periodic", None) => PythonHealthKind::Periodic,
        ("probe", Some(principal)) => {
            PythonHealthKind::Probe(principal.parse().map_err(|_| LedgerError::InvalidSchema)?)
        }
        _ => return Err(LedgerError::InvalidSchema),
    };
    let owner = PythonHealthOwner {
        request_id: id,
        node,
        kind,
    };
    validate(&owner)?;
    Ok(Some(owner))
}

impl WriterSession {
    /// Internal identity lookup for the trusted Python health adapters.
    /// They continue to validate enrollment, credentials and receipt access.
    pub fn python_health_owner(
        &self,
        id: RequestId,
    ) -> Result<Option<PythonHealthOwner>, LedgerError> {
        if !self.gateway {
            return Err(LedgerError::WrongLedger);
        }
        health_owner(&self.ledger.db, id)
    }

    /// Called only after the original Python authority admits this purpose.
    /// True is a first assignment. False permits reconciliation only. The
    /// caller must preserve uncertainty after an interrupted handoff.
    pub fn claim_python_health(&mut self, owner: &PythonHealthOwner) -> Result<bool, LedgerError> {
        self.claim_health(owner, false)
    }

    /// Keeps the timer or fixed-purpose probe sender in the drain until its
    /// exchange finishes. Existing claims allow observation only.
    pub fn claim_python_health_dispatch(
        &mut self,
        owner: &PythonHealthOwner,
    ) -> Result<Option<super::GatewaySendPermit>, LedgerError> {
        Ok(self
            .claim_health(owner, true)?
            .then(|| self.gateway_send_permit()))
    }

    fn claim_health(
        &mut self,
        owner: &PythonHealthOwner,
        tracked: bool,
    ) -> Result<bool, LedgerError> {
        if !self.gateway {
            return Err(LedgerError::WrongLedger);
        }
        validate(owner)?;
        let ledger = &mut self.ledger;
        let tx = ledger
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if let Some(prior) = health_owner(&tx, owner.request_id)? {
            return if prior == *owner {
                Ok(false)
            } else {
                Err(LedgerError::BindingMismatch)
            };
        }
        if owner.kind == PythonHealthKind::Periodic
            && periodic_scope(&tx)?.binary_search(&owner.node).is_err()
        {
            return Err(LedgerError::BindingMismatch);
        }
        let id = owner.request_id.to_string();
        let occupied: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM gateway_routes WHERE request_id=?1)
              OR EXISTS(SELECT 1 FROM requests WHERE request_id=?1)",
                [&id],
                |row| row.get(0),
            )
            .map_err(storage)?;
        if occupied {
            return Err(LedgerError::BindingMismatch);
        }
        super::gateway_cutover::admit(&tx, &owner.node, ExecutionBackend::Python)?;
        if !tracked && super::gateway_cutover::requires_permit(&tx)? {
            return Err(LedgerError::InvalidTransition);
        }
        let count = route_count(&tx)?;
        if ledger
            .record_limit
            .is_some_and(|limit| count >= limit.get())
        {
            return Err(LedgerError::Capacity);
        }
        if let Some(budget) = ledger.byte_budget {
            budget.check_admission(&tx)?;
        }
        insert(&tx, &mut tx.prepare(INSERT_HEALTH).map_err(storage)?, owner)?;
        if let Some(budget) = ledger.byte_budget {
            budget.check_pages(&tx, count + 1)?;
        }
        tx.commit().map_err(storage)?;
        Ok(true)
    }
}
