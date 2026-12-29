//! Immutable backend ownership in the gateway's existing writer database.
use super::gateway_health::{health_owner, is_periodic_id, route_count, scoped_periodic_id};
use super::*;
use remote_auth::{AuthorizedPrincipal, CoreAccess, PrincipalId};
use remote_protocol::NodeId;

pub(super) const GATEWAY_SCHEMA_VERSION: i64 = 12;

pub(super) fn initialize(db: &Connection) -> Result<(), LedgerError> {
    db.pragma_update(None, "user_version", GATEWAY_SCHEMA_VERSION)
        .map_err(storage)?;
    db.execute_batch(include_str!("schema_gateway.sql"))
        .map_err(storage)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExecutionBackend {
    Python,
    Rust,
}

/// A projected identity from the original Python ownership authority.
/// Construct only from the complete, stable cutover snapshot.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct HistoricalPythonOwner {
    pub request_id: RequestId,
    pub principal: PrincipalId,
    pub node: NodeId,
}

pub(super) fn seed_python_history(
    db: &Connection,
    history: &[HistoricalPythonOwner],
    limit: NonZeroU32,
) -> Result<(), LedgerError> {
    if history.len() > limit.get() as usize {
        return Err(LedgerError::Capacity);
    }
    for owner in history {
        if is_periodic_id(&owner.node, owner.request_id)
            || scoped_periodic_id(db, owner.request_id)?
        {
            return Err(LedgerError::BindingMismatch);
        }
        db.execute(
            "INSERT INTO gateway_routes VALUES (?1,?2,?3,'python',NULL,'cutover')",
            params![
                owner.request_id.to_string(),
                owner.principal.to_string(),
                owner.node.as_str()
            ],
        )
        .map_err(storage)?;
    }
    let stored = ownership_rows(
        db,
        "SELECT request_id,principal,node FROM gateway_routes WHERE backend='python' AND origin='cutover' ORDER BY request_id LIMIT ?1",
        limit,
    )?;
    require_exact_history(&stored, history)?;
    Ok(())
}

pub(super) fn ownership_rows(
    db: &Connection,
    sql: &str,
    limit: NonZeroU32,
) -> Result<Vec<HistoricalPythonOwner>, LedgerError> {
    let mut query = db.prepare(sql).map_err(storage)?;
    let mut rows = query.query([i64::from(limit.get()) + 1]).map_err(storage)?;
    let mut owners = Vec::new();
    while let Some(row) = rows.next().map_err(storage)? {
        if owners.len() >= limit.get() as usize {
            return Err(LedgerError::Capacity);
        }
        let parse = |field| row.get::<_, String>(field).map_err(storage);
        owners.push(HistoricalPythonOwner {
            request_id: parse(0)?
                .parse()
                .map_err(|_| LedgerError::BindingMismatch)?,
            principal: parse(1)?
                .parse()
                .map_err(|_| LedgerError::BindingMismatch)?,
            node: parse(2)?
                .parse()
                .map_err(|_| LedgerError::BindingMismatch)?,
        });
    }
    // Canonical request IDs use the same order in SQLite and Rust. Reject
    // duplicate IDs or a noncanonical authority rather than deduplicating.
    if owners
        .windows(2)
        .any(|pair| pair[0].request_id >= pair[1].request_id)
    {
        return Err(LedgerError::BindingMismatch);
    }
    Ok(owners)
}

pub(super) fn require_exact_history(
    authoritative: &[HistoricalPythonOwner],
    proposed: &[HistoricalPythonOwner],
) -> Result<(), LedgerError> {
    if authoritative.len() != proposed.len() {
        return Err(LedgerError::BindingMismatch);
    }
    let mut ordered = proposed.iter().collect::<Vec<_>>();
    ordered.sort_unstable();
    if !authoritative.iter().eq(ordered) {
        return Err(LedgerError::BindingMismatch);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PythonOwnership {
    Historical,
    Assigned,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GatewayOwnership {
    Python(PythonOwnership),
    Rust,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GatewayRouteClaim {
    New(ExecutionBackend),
    Prior(GatewayOwnership),
}

impl WriterSession {
    pub fn gateway_ownership(
        &self,
        id: RequestId,
        principal: AuthorizedPrincipal,
        node: &NodeId,
    ) -> Result<Option<GatewayOwnership>, LedgerError> {
        self.require_gateway(principal)?;
        lookup_backend(&self.ledger.db, id, principal, node)
    }

    /// Commit the backend before returning any dispatch route. Rechecking
    /// inside the write transaction keeps lookup and first assignment atomic.
    /// A previous assignment can be reconciled, regardless of configuration.
    pub fn assign_gateway_backend(
        &mut self,
        args: &GatewayExecArgs,
        principal: AuthorizedPrincipal,
        backend: ExecutionBackend,
    ) -> Result<GatewayRouteClaim, LedgerError> {
        self.assign_gateway_route(args, principal, backend, false)
    }

    /// A sender must retain the permit until its one-shot exchange completes.
    pub fn claim_gateway_dispatch(
        &mut self,
        args: &GatewayExecArgs,
        principal: AuthorizedPrincipal,
        backend: ExecutionBackend,
    ) -> Result<(GatewayRouteClaim, Option<super::GatewaySendPermit>), LedgerError> {
        let claim = self.assign_gateway_route(args, principal, backend, true)?;
        let permit = matches!(
            claim,
            GatewayRouteClaim::New(_) | GatewayRouteClaim::Prior(GatewayOwnership::Rust)
        )
        .then(|| self.gateway_send_permit());
        Ok((claim, permit))
    }

    fn assign_gateway_route(
        &mut self,
        args: &GatewayExecArgs,
        principal: AuthorizedPrincipal,
        backend: ExecutionBackend,
        tracked: bool,
    ) -> Result<GatewayRouteClaim, LedgerError> {
        self.require_gateway(principal)?;
        let ledger = &mut self.ledger;
        let tx = ledger
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let id = args.request_id();
        let digest = Sha256::digest(args.command().as_str().as_bytes());
        if let Some(prior) = lookup_backend(&tx, id, principal, args.node())? {
            if prior == GatewayOwnership::Rust {
                super::gateway_cutover::admit(&tx, args.node(), ExecutionBackend::Rust)?;
                if !tracked && super::gateway_cutover::requires_permit(&tx)? {
                    return Err(LedgerError::InvalidTransition);
                }
                let persisted: Vec<u8> = tx
                    .query_row(
                        "SELECT command_digest FROM gateway_routes WHERE request_id=?1",
                        [id.to_string()],
                        |row| row.get(0),
                    )
                    .map_err(storage)?;
                if persisted != digest[..] {
                    return Err(LedgerError::BindingMismatch);
                }
            }
            return Ok(GatewayRouteClaim::Prior(prior));
        }
        super::gateway_cutover::admit(&tx, args.node(), backend)?;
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
        let name = match backend {
            ExecutionBackend::Python => "python",
            ExecutionBackend::Rust => "rust",
        };
        let stored_digest = (backend == ExecutionBackend::Rust).then_some(&digest[..]);
        tx.execute(
            "INSERT INTO gateway_routes VALUES (?1,?2,?3,?4,?5,'assigned')",
            params![
                id.to_string(),
                principal.id().to_string(),
                args.node().as_str(),
                name,
                stored_digest
            ],
        )
        .map_err(storage)?;
        if let Some(budget) = ledger.byte_budget {
            budget.check_pages(&tx, count + 1)?;
        }
        tx.commit().map_err(storage)?;
        Ok(GatewayRouteClaim::New(backend))
    }

    fn require_gateway(&self, principal: AuthorizedPrincipal) -> Result<(), LedgerError> {
        if !self.gateway {
            return Err(LedgerError::WrongLedger);
        }
        if principal.access() != CoreAccess::Execute {
            return Err(LedgerError::BindingMismatch);
        }
        Ok(())
    }
}

fn lookup_backend(
    db: &Connection,
    id: RequestId,
    principal: AuthorizedPrincipal,
    node: &NodeId,
) -> Result<Option<GatewayOwnership>, LedgerError> {
    if is_periodic_id(node, id) || scoped_periodic_id(db, id)? || health_owner(db, id)?.is_some() {
        return Err(LedgerError::BindingMismatch);
    }
    let row = db
        .query_row(
            "SELECT principal,node,backend,origin FROM gateway_routes WHERE request_id=?1",
            [id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    match row {
        Some((owner, recorded_node, backend, origin))
            if owner == principal.id().to_string() && recorded_node == node.as_str() =>
        {
            let ownership = match (backend.as_str(), origin.as_str()) {
                ("python", "cutover") => GatewayOwnership::Python(PythonOwnership::Historical),
                ("python", "assigned") => GatewayOwnership::Python(PythonOwnership::Assigned),
                ("rust", "assigned") => GatewayOwnership::Rust,
                _ => return Err(LedgerError::InvalidSchema),
            };
            Ok(Some(ownership))
        }
        Some(_) => Err(LedgerError::BindingMismatch),
        // A retained request with no ownership record may predate this
        // router. It cannot be interpreted as an unclaimed new ID.
        None if lookup(db, id)?.is_some() => Err(LedgerError::BindingMismatch),
        None => Ok(None),
    }
}
