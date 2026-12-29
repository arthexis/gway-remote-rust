//! Immutable backend ownership in the gateway's existing writer database.
use super::*;
use remote_auth::{AuthorizedPrincipal, CoreAccess};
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GatewayRouteClaim {
    New(ExecutionBackend),
    Prior(ExecutionBackend),
}

impl WriterSession {
    pub fn gateway_backend(
        &self,
        id: RequestId,
        principal: AuthorizedPrincipal,
        node: &NodeId,
    ) -> Result<Option<ExecutionBackend>, LedgerError> {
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
        self.require_gateway(principal)?;
        let ledger = &mut self.ledger;
        let tx = ledger
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let id = args.request_id();
        let digest = Sha256::digest(args.command().as_str().as_bytes());
        if let Some(prior) = lookup_backend(&tx, id, principal, args.node())? {
            if prior == ExecutionBackend::Rust {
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
        let count: u32 = tx
            .query_row("SELECT count(*) FROM gateway_routes", [], |row| row.get(0))
            .map_err(storage)?;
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
            "INSERT INTO gateway_routes VALUES (?1,?2,?3,?4,?5)",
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
) -> Result<Option<ExecutionBackend>, LedgerError> {
    let row = db
        .query_row(
            "SELECT principal,node,backend FROM gateway_routes WHERE request_id=?1",
            [id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    match row {
        Some((owner, recorded_node, backend))
            if owner == principal.id().to_string() && recorded_node == node.as_str() =>
        {
            match backend.as_str() {
                "python" => Ok(Some(ExecutionBackend::Python)),
                "rust" => Ok(Some(ExecutionBackend::Rust)),
                _ => Err(LedgerError::InvalidSchema),
            }
        }
        Some(_) => Err(LedgerError::BindingMismatch),
        // A retained request with no ownership record may predate this
        // router. It cannot be interpreted as an unclaimed new ID.
        None if lookup(db, id)?.is_some() => Err(LedgerError::BindingMismatch),
        None => Ok(None),
    }
}
