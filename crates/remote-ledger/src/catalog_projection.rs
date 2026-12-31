//! Bounded Watchtower-side projection. The caller owns its protected directory
//! and gets a fresh peer decision and installation pin from existing authority.
use super::*;
use remote_auth::{NodeIntent, PinnedEndpoint};
use remote_protocol::{CatalogSnapshot, CatalogWireError, MAX_CATALOG_BYTES};

const MAX_DATABASE: u64 = 64 * 1024 * 1024;
const MAX_HISTORY: i64 = 512;
const MAX_PER_NODE: i64 = 128;
const APP: i64 = 0x4757_4350;
const DDL: &str = "CREATE TABLE projection (
    node TEXT NOT NULL,
    host_key TEXT NOT NULL,
    installation TEXT NOT NULL,
    epoch INTEGER NOT NULL CHECK(epoch>=0),
    canonical BLOB NOT NULL CHECK(length(canonical) BETWEEN 1 AND 2097152),
    PRIMARY KEY(node,epoch)
) STRICT, WITHOUT ROWID;
CREATE TRIGGER projection_no_update BEFORE UPDATE ON projection
BEGIN SELECT RAISE(ABORT,'projection_history'); END;
CREATE TRIGGER projection_no_delete BEFORE DELETE ON projection
BEGIN SELECT RAISE(ABORT,'projection_history'); END;
CREATE TRIGGER projection_no_replace BEFORE INSERT ON projection
WHEN EXISTS(SELECT 1 FROM projection WHERE node=NEW.node AND epoch>=NEW.epoch)
BEGIN SELECT RAISE(ABORT,'projection_history'); END;";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionError {
    Ledger(LedgerError),
    Wire(CatalogWireError),
    Binding,
    Stale,
    Conflict,
}

impl From<LedgerError> for ProjectionError {
    fn from(error: LedgerError) -> Self {
        Self::Ledger(error)
    }
}

impl From<CatalogWireError> for ProjectionError {
    fn from(error: CatalogWireError) -> Self {
        Self::Wire(error)
    }
}

impl ProjectionError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Ledger(error) => error.code(),
            Self::Wire(error) => error.code(),
            Self::Binding => "provider_catalog_binding",
            Self::Stale => "provider_catalog_stale",
            Self::Conflict => "provider_catalog_conflict",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionChange {
    Installed(i64),
    Unchanged(i64),
}

pub struct CatalogProjection(Connection);

impl CatalogProjection {
    /// Create a separate gateway cache. Parent, file and sidecars must live in
    /// a protected, stationary directory controlled by the gateway operator.
    pub fn create(path: &Path) -> Result<Self, ProjectionError> {
        writer::writer_path(path)?;
        offline::standalone(path)?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                LedgerError::AlreadyExists
            } else {
                storage(error)
            }
        })?;
        let mut db = open_file(path)?;
        db.set_limit(
            rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH,
            i32::try_from(MAX_CATALOG_BYTES + 1024).map_err(storage)?,
        )
        .map_err(storage)?;
        offline::cap_pages(&db, MAX_DATABASE)?;
        let tx = db.transaction().map_err(storage)?;
        tx.execute_batch(DDL).map_err(storage)?;
        tx.pragma_update(None, "application_id", APP)
            .map_err(storage)?;
        tx.pragma_update(None, "user_version", 1).map_err(storage)?;
        tx.commit().map_err(storage)?;
        Ok(Self(db))
    }

    pub fn open(path: &Path) -> Result<Self, ProjectionError> {
        writer::writer_path(path)?;
        let size = offline::check_image(path, MAX_DATABASE)?;
        let mut db = open_file(path)?;
        db.set_limit(
            rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH,
            i32::try_from(MAX_CATALOG_BYTES + 1024).map_err(storage)?,
        )
        .map_err(storage)?;
        let tx = db.transaction().map_err(storage)?;
        offline::check_size(&tx, size)?;
        let app: i64 = tx
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .map_err(storage)?;
        let version: i64 = tx
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(storage)?;
        let reference = Connection::open_in_memory().map_err(storage)?;
        reference.execute_batch(DDL).map_err(storage)?;
        if app != APP || version != 1 || objects(&tx)? != objects(&reference)? {
            return Err(LedgerError::InvalidSchema.into());
        }
        offline::check_integrity(&tx)?;
        tx.rollback().map_err(storage)?;
        offline::cap_pages(&db, MAX_DATABASE)?;
        Ok(Self(db))
    }

    /// The pin comes from protected enrollment data, independent of the body.
    /// A failed refresh or missing current enrollment must bypass this API.
    pub fn receive(
        &mut self,
        call: &AuthenticatedNodeCall,
        pin: RequestId,
        raw: &[u8],
        traceparent: Option<&str>,
    ) -> Result<ProjectionChange, ProjectionError> {
        let endpoint = peer(call)?;
        if let Some(trace) = traceparent {
            remote_protocol::ProviderTraceContext::parse(trace)
                .map_err(|_| CatalogWireError::Invalid)?;
        }
        let incoming = CatalogSnapshot::decode(raw)?;
        if incoming.installation() != pin {
            return Err(ProjectionError::Binding);
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if let Some(prior) = latest(&tx, endpoint, pin)? {
            if incoming.epoch() < prior.epoch() {
                return Err(ProjectionError::Stale);
            }
            if incoming.epoch() == prior.epoch() {
                return if incoming.canonical_bytes() == prior.canonical_bytes() {
                    Ok(ProjectionChange::Unchanged(prior.epoch()))
                } else {
                    Err(ProjectionError::Conflict)
                };
            }
            prior.verify_successor(&incoming)?;
        }
        let node = endpoint.node().to_string();
        let (total, per_node, other_node): (i64, i64, bool) = tx
            .query_row(
                "SELECT count(*), coalesce(sum(node=?1),0),
                    coalesce(max(node<>?1 AND installation=?2),0)
             FROM projection",
                params![node, pin.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(storage)?;
        if other_node {
            return Err(ProjectionError::Binding);
        }
        if total >= MAX_HISTORY || per_node >= MAX_PER_NODE {
            return Err(LedgerError::Capacity.into());
        }
        let path = Path::new(tx.path().ok_or(LedgerError::Storage)?);
        // Keep space for SQLite's rollback journal. The page ceiling is
        // logical, and allocation/IO may still fail during the transaction.
        if fs2::available_space(path.parent().ok_or(LedgerError::Storage)?).map_err(storage)?
            < MAX_DATABASE
        {
            return Err(LedgerError::Capacity.into());
        }
        tx.execute(
            "INSERT INTO projection VALUES (?1,?2,?3,?4,?5)",
            params![
                node,
                endpoint.host_key().storage_digest().to_string(),
                pin.to_string(),
                incoming.epoch(),
                incoming.canonical_bytes(),
            ],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)?;
        Ok(ProjectionChange::Installed(incoming.epoch()))
    }

    /// Resolve a catalog selector through the current authenticated route.
    /// Execution and read scopes remain distinct and are checked by the adapter.
    pub fn for_invocation(
        &self,
        call: &AuthenticatedNodeCall,
        pin: RequestId,
    ) -> Result<Option<CatalogSnapshot>, ProjectionError> {
        let route = call.route();
        if !matches!(
            route.intent(),
            NodeIntent::ProviderRead | NodeIntent::ProviderExecute
        ) {
            return Err(ProjectionError::Binding);
        }
        latest(&self.0, route.endpoint(), pin)
    }

    /// Cached metadata for a currently authenticated peer. It is not evidence
    /// that this catalog remains callable or that a provider is running.
    pub fn current(
        &self,
        call: &AuthenticatedNodeCall,
        pin: RequestId,
    ) -> Result<Option<CatalogSnapshot>, ProjectionError> {
        latest(&self.0, peer(call)?, pin)
    }
}

fn peer(call: &AuthenticatedNodeCall) -> Result<&PinnedEndpoint, ProjectionError> {
    let route = call.route();
    if route.intent() != NodeIntent::ProviderRead {
        return Err(ProjectionError::Binding);
    }
    Ok(route.endpoint())
}

fn objects(db: &Connection) -> Result<Vec<String>, LedgerError> {
    let mut stmt = db
        .prepare("SELECT sql FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%' ORDER BY name")
        .map_err(storage)?;
    stmt.query_map([], |r| r.get(0))
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)
}

fn latest(
    db: &Connection,
    endpoint: &PinnedEndpoint,
    pin: RequestId,
) -> Result<Option<CatalogSnapshot>, ProjectionError> {
    let prior = db
        .query_row(
            "SELECT host_key,installation,epoch,canonical FROM projection
         WHERE node=?1 ORDER BY epoch DESC LIMIT 1",
            [endpoint.node().to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Vec<u8>>(3)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    prior
        .map(|(key, install, epoch, canonical)| {
            if key != endpoint.host_key().storage_digest().to_string() || install != pin.to_string()
            {
                return Err(ProjectionError::Binding);
            }
            let snapshot = CatalogSnapshot::decode(&canonical)?;
            if snapshot.installation() != pin
                || snapshot.epoch() != epoch
                || snapshot.canonical_bytes() != canonical
            {
                return Err(LedgerError::InvalidSchema.into());
            }
            Ok(snapshot)
        })
        .transpose()
}
