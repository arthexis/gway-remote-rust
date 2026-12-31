//! Explicit, installation-local provider catalog. Invocation is a separate boundary.
use super::*;
use remote_protocol::{ProviderManifest, ProviderScope};
use serde_json::{Value, json};
use std::num::NonZeroU64;

pub(super) const VERSION: i64 = 14;
const BASE_WITH_CATALOG: i64 = 15;
const PROFILED_WITH_CATALOG: i64 = 16;

pub(super) const fn base_shape(version: i64) -> (i64, bool) {
    match version {
        VERSION => (SCHEMA_VERSION, true),
        BASE_WITH_CATALOG => (PREVIOUS_SCHEMA_VERSION, true),
        PROFILED_WITH_CATALOG => (PROFILE_SCHEMA_VERSION, true),
        _ => (version, false),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogUpgradeSource {
    Base,
    NativeOutput,
    Profiled,
}

impl CatalogUpgradeSource {
    pub const fn from_schema(version: i64) -> Option<Self> {
        match version {
            PREVIOUS_SCHEMA_VERSION => Some(Self::Base),
            SCHEMA_VERSION => Some(Self::NativeOutput),
            PROFILE_SCHEMA_VERSION => Some(Self::Profiled),
            _ => None,
        }
    }

    pub const fn source_schema(self) -> i64 {
        match self {
            Self::Base => PREVIOUS_SCHEMA_VERSION,
            Self::NativeOutput => SCHEMA_VERSION,
            Self::Profiled => PROFILE_SCHEMA_VERSION,
        }
    }

    pub const fn target_schema(self) -> i64 {
        match self {
            Self::Base => BASE_WITH_CATALOG,
            Self::NativeOutput => VERSION,
            Self::Profiled => PROFILED_WITH_CATALOG,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CatalogUpgrade<'a> {
    pub source: CatalogUpgradeSource,
    pub backup: &'a Path,
    pub baseline: WriterContinuity,
}
const DDL: &str = include_str!("../migrations/provider-catalog-v1/001_catalog.sql");
const MAX_PROVIDERS: u32 = 32;
const MAX_REVISIONS: i64 = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogError {
    Ledger(LedgerError),
    Unsupported,
    Conflict,
    InvalidSource,
    NotQuiescent,
    Evidence,
    Corrupt,
}

impl From<LedgerError> for CatalogError {
    fn from(value: LedgerError) -> Self {
        Self::Ledger(value)
    }
}

impl CatalogError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Ledger(error) => error.code(),
            Self::Unsupported => "provider_catalog_schema",
            Self::Conflict => "provider_generation_conflict",
            Self::InvalidSource => "provider_source_id",
            Self::NotQuiescent => "provider_catalog_not_quiescent",
            Self::Evidence => "provider_artifact_unverified",
            Self::Corrupt => "provider_catalog_integrity",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct CatalogHead {
    pub generation: i64,
    pub manifest_sha256: Option<Sha256Digest>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CatalogChange {
    pub head: CatalogHead,
    pub changed: bool,
}

pub(super) fn initialize(db: &Connection) -> Result<(), LedgerError> {
    db.execute_batch(DDL).map_err(storage)
}

pub(super) fn validate_events(db: &Connection) -> Result<(), LedgerError> {
    let invalid: bool = db.query_row(
        "SELECT (SELECT count(*) FROM providers)>32
             OR EXISTS(SELECT 1 FROM providers p WHERE NOT EXISTS(
                  SELECT 1 FROM provider_events e WHERE e.provider_id=p.id))
             OR EXISTS(SELECT 1 FROM provider_revisions r WHERE NOT EXISTS(
                  SELECT 1 FROM provider_events e WHERE e.provider_id=r.provider_id
                  AND e.revision_generation=r.generation))
             OR EXISTS(SELECT 1 FROM provider_events GROUP BY provider_id
                  HAVING min(generation)<>1 OR max(generation)<>count(*))
             OR EXISTS(SELECT 1 FROM provider_revisions GROUP BY provider_id HAVING count(*)>128)
             OR EXISTS(SELECT 1 FROM provider_events e WHERE e.action='withdrawn' AND NOT EXISTS(
                  SELECT 1 FROM provider_events prev WHERE prev.provider_id=e.provider_id
                  AND prev.generation=e.generation-1 AND prev.action='activated'))
             OR EXISTS(SELECT 1 FROM provider_tools GROUP BY provider_id,generation HAVING count(*)>64)",
        [],
        |row| row.get(0),
    ).map_err(|_| LedgerError::InvalidSchema)?;
    if invalid {
        return Err(LedgerError::InvalidSchema);
    }
    Ok(())
}

fn require_catalog(db: &Connection) -> Result<(), CatalogError> {
    let version: i64 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(storage)?;
    if !base_shape(version).1 {
        return Err(CatalogError::Unsupported);
    }
    Ok(())
}

fn current(db: &Connection, source: &str) -> Result<Option<(i64, CatalogHead)>, CatalogError> {
    let entry = db
        .query_row(
            "SELECT id,generation,manifest_sha256 FROM current_providers WHERE source_id=?1",
            [source],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    entry
        .map(|(id, generation, digest)| {
            let manifest_sha256 = digest
                .map(|digest| digest.parse())
                .transpose()
                .map_err(|_| CatalogError::Corrupt)?;
            Ok((
                id,
                CatalogHead {
                    generation,
                    manifest_sha256,
                },
            ))
        })
        .transpose()
}

fn empty() -> CatalogHead {
    CatalogHead {
        generation: 0,
        manifest_sha256: None,
    }
}

fn next(generation: i64) -> Result<i64, CatalogError> {
    generation
        .checked_add(1)
        .ok_or(LedgerError::Capacity.into())
}

fn label(scope: ProviderScope) -> &'static str {
    match scope {
        ProviderScope::Read => "read",
        ProviderScope::Execute => "execute",
    }
}

fn digest(bytes: &[u8]) -> Sha256Digest {
    Sha256Digest::from_bytes(Sha256::digest(bytes).into())
}

impl WriterSession {
    /// Explicit fresh shape. Existing ledgers are never converted on open.
    pub fn create_catalog(
        path: &Path,
        record_limit: NonZeroU32,
        budget: WriterByteBudget,
    ) -> Result<Self, LedgerError> {
        Self::initialize_catalog(path, record_limit, budget)
    }

    /// Apply the catalog-only forward addition under a pre-established
    /// offline maintenance fence. The caller retains a sealed independent
    /// backup, attests the source release, and keeps serving units stopped.
    /// Neither the backup nor a previously committed catalog is rewritten.
    pub fn upgrade_catalog(
        path: &Path,
        record_limit: NonZeroU32,
        budget: WriterByteBudget,
        upgrade: CatalogUpgrade<'_>,
    ) -> Result<bool, CatalogError> {
        Self::upgrade_catalog_inner(path, record_limit, budget, upgrade, |_| {}, |_| {})
    }

    fn upgrade_catalog_inner(
        path: &Path,
        record_limit: NonZeroU32,
        budget: WriterByteBudget,
        upgrade: CatalogUpgrade<'_>,
        before_transaction: impl FnOnce(&Connection),
        before_commit: impl FnOnce(&Connection),
    ) -> Result<bool, CatalogError> {
        let mut writer = Self::open_bounded(path, record_limit, budget)?;
        if writer.ledger_id() != upgrade.baseline.ledger_id {
            return Err(LedgerError::WrongLedger.into());
        }
        let expected_path = writer::writer_path(path)?;
        if writer::writer_path(upgrade.backup)? == expected_path {
            return Err(CatalogError::Evidence);
        }
        let (backup, size) = offline::open_image(upgrade.backup, budget.database_bytes)?;
        let (backup_id, backup_path, _, _) = validate_schema(&backup)?;
        let schema_version = |db: &Connection| -> Result<i64, LedgerError> {
            db.pragma_query_value(None, "user_version", |row| row.get(0))
                .map_err(storage)
        };
        if backup_id != upgrade.baseline.ledger_id
            || backup_path.as_deref() != Some(expected_path.as_str())
            || schema_version(&backup)? != upgrade.source.source_schema()
            || writer::image_digest(upgrade.backup, size, budget.database_bytes)?
                != upgrade.baseline.image_sha256
        {
            return Err(CatalogError::Evidence);
        }
        offline::check_size(&backup, size)?;
        offline::check_integrity(&backup)?;
        let current = schema_version(&writer.ledger.db)?;
        if current == upgrade.source.target_schema() {
            return Ok(false);
        }
        if current != upgrade.source.source_schema() {
            return Err(CatalogError::Unsupported);
        }
        if writer.continuity_checkpoint()? != upgrade.baseline {
            return Err(CatalogError::Evidence);
        }

        let db = &mut writer.ledger.db;
        budget.check_admission(db)?;
        before_transaction(db);
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let active: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM request_current
              WHERE state IN ('reserved','dispatching','dispatched','uncertain','unknown'))",
                [],
                |row| row.get(0),
            )
            .map_err(storage)?;
        if active {
            return Err(CatalogError::NotQuiescent);
        }
        initialize(&tx)?;
        tx.pragma_update(None, "user_version", upgrade.source.target_schema())
            .map_err(storage)?;
        let (target_id, target_path, _, _) = validate_schema(&tx)?;
        if target_id != upgrade.baseline.ledger_id || target_path != backup_path {
            return Err(LedgerError::WrongLedger.into());
        }
        offline::check_integrity(&tx)?;
        budget.check_pages(&tx, record_limit.get())?;
        before_commit(&tx);
        tx.commit().map_err(storage)?;
        Ok(true)
    }

    /// Only a caller operating as the local installation owner can attest the
    /// executable. Recheck that private evidence again before committing.
    pub fn register_provider(
        &mut self,
        manifest: &ProviderManifest,
        expected: i64,
        observed_at: i64,
        mut verify: impl FnMut() -> Result<String, CatalogError>,
    ) -> Result<CatalogChange, CatalogError> {
        require_catalog(&self.ledger.db)?;
        let budget = self.ledger.byte_budget.ok_or(LedgerError::Capacity)?;
        let records = self.ledger.record_limit.ok_or(LedgerError::Capacity)?.get();
        let bytes = manifest
            .canonical_json()
            .map_err(|_| CatalogError::Corrupt)?;
        let hash = digest(&bytes);
        let source = manifest.source_id();
        let artifact = verify()?;
        if artifact.is_empty() || artifact.len() > 4096 {
            return Err(CatalogError::Evidence);
        }
        let tx = self
            .ledger
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let prior = current(&tx, source)?;
        if let Some((id, head)) = &prior
            && head.manifest_sha256 == Some(hash)
        {
            let same: bool = tx
                .query_row(
                    "SELECT manifest=?3 AND artifact_identity=?4 FROM provider_revisions
                 WHERE (provider_id,generation)=(?1,?2)",
                    params![id, head.generation, bytes, artifact],
                    |row| row.get(0),
                )
                .map_err(storage)?;
            if !same {
                return Err(CatalogError::Conflict);
            }
            if verify()? != artifact {
                return Err(CatalogError::Evidence);
            }
            let (_, head) = prior.ok_or(CatalogError::Corrupt)?;
            return Ok(CatalogChange {
                head,
                changed: false,
            });
        }
        let previous = prior.as_ref().map_or(0, |(_, row)| row.generation);
        if previous != expected {
            return Err(CatalogError::Conflict);
        }
        budget.check_admission(&tx)?;
        let generation = next(previous)?;
        let id = if let Some((id, _)) = prior {
            id
        } else {
            let count: u32 = tx
                .query_row("SELECT count(*) FROM providers", [], |row| row.get(0))
                .map_err(storage)?;
            if count >= MAX_PROVIDERS {
                return Err(LedgerError::Capacity.into());
            }
            tx.execute(
                "INSERT INTO providers(ledger_singleton,source_id) VALUES (1,?1)",
                [source],
            )
            .map_err(storage)?;
            tx.last_insert_rowid()
        };
        let revision = manifest.revision().map(|value| value.to_string());
        let executable = manifest.transport().executable_sha256().to_string();
        let (count, conflict): (i64, i64) = tx.query_row(
            "SELECT count(*), coalesce(max(executable_sha256=?2 AND revision IS ?3 AND manifest<>?4),0)
             FROM provider_revisions WHERE provider_id=?1",
            params![id, executable, revision, bytes],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).map_err(storage)?;
        if conflict != 0 {
            return Err(CatalogError::Conflict);
        }
        if count >= MAX_REVISIONS {
            return Err(LedgerError::Capacity.into());
        }
        tx.execute(
            "INSERT INTO provider_revisions VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                id,
                generation,
                revision,
                hash.to_string(),
                executable,
                bytes,
                artifact
            ],
        )
        .map_err(storage)?;
        for tool in manifest.tools() {
            tx.execute(
                "INSERT INTO provider_tools VALUES (?1,?2,?3,?4)",
                params![id, generation, tool.name(), label(tool.required_scope())],
            )
            .map_err(storage)?;
        }
        tx.execute(
            "INSERT INTO provider_events VALUES (?1,?2,?2,'activated',?3)",
            params![id, generation, observed_at],
        )
        .map_err(storage)?;
        budget.check_pages(&tx, records)?;
        if verify()? != artifact {
            return Err(CatalogError::Evidence);
        }
        tx.commit().map_err(storage)?;
        Ok(CatalogChange {
            head: CatalogHead {
                generation,
                manifest_sha256: Some(hash),
            },
            changed: true,
        })
    }

    pub fn withdraw_provider(
        &mut self,
        source: &str,
        expected: i64,
        observed_at: i64,
    ) -> Result<CatalogChange, CatalogError> {
        if !ProviderManifest::valid_source_id(source) {
            return Err(CatalogError::InvalidSource);
        }
        require_catalog(&self.ledger.db)?;
        let tx = self
            .ledger
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let Some((id, head)) = current(&tx, source)? else {
            return Ok(CatalogChange {
                head: empty(),
                changed: false,
            });
        };
        if head.manifest_sha256.is_none() {
            return Ok(CatalogChange {
                head,
                changed: false,
            });
        }
        if head.generation != expected {
            return Err(CatalogError::Conflict);
        }
        let budget = self.ledger.byte_budget.ok_or(LedgerError::Capacity)?;
        let records = self.ledger.record_limit.ok_or(LedgerError::Capacity)?.get();
        budget.check_admission(&tx)?;
        let generation = next(head.generation)?;
        tx.execute(
            "INSERT INTO provider_events VALUES (?1,?2,NULL,'withdrawn',?3)",
            params![id, generation, observed_at],
        )
        .map_err(storage)?;
        budget.check_pages(&tx, records)?;
        tx.commit().map_err(storage)?;
        Ok(CatalogChange {
            head: CatalogHead {
                generation,
                manifest_sha256: None,
            },
            changed: true,
        })
    }
}

fn snapshot<T>(
    path: &Path,
    limit: NonZeroU64,
    read: impl FnOnce(&Connection) -> Result<T, CatalogError>,
) -> Result<T, CatalogError> {
    let (mut db, size) = offline::open_image(path, limit.get())?;
    // The canonical manifest is independently bounded by the wire decoder.
    db.set_limit(rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH, 1024 * 1024)
        .map_err(storage)?;
    let tx = db.transaction().map_err(storage)?;
    offline::check_size(&tx, size)?;
    require_catalog(&tx)?;
    let (_, bound, _, _) = validate_schema(&tx)?;
    let expected = writer::writer_path(path)?;
    if bound.as_deref() != Some(expected.as_str()) {
        return Err(LedgerError::WrongLedger.into());
    }
    let value = read(&tx)?;
    tx.rollback().map_err(storage)?;
    Ok(value)
}

pub fn provider_status(
    path: &Path,
    limit: NonZeroU64,
    source: &str,
) -> Result<CatalogHead, CatalogError> {
    if !ProviderManifest::valid_source_id(source) {
        return Err(CatalogError::InvalidSource);
    }
    snapshot(path, limit, |db| {
        Ok(current(db, source)?.map_or_else(empty, |(_, head)| head))
    })
}

/// The public catalog excludes private manifest fields and the resolved
/// artifact. Check the stored projections against the canonical declaration.
pub fn provider_catalog(path: &Path, limit: NonZeroU64) -> Result<Vec<Value>, CatalogError> {
    snapshot(path, limit, read_active)
}

fn read_active(db: &Connection) -> Result<Vec<Value>, CatalogError> {
    let mut query = db
        .prepare(
            "SELECT p.source_id,p.generation,p.manifest_sha256,r.manifest
             FROM current_providers p JOIN provider_revisions r
             ON (p.id,p.generation)=(r.provider_id,r.generation)
             WHERE p.action='activated' ORDER BY p.source_id",
        )
        .map_err(storage)?;
    let mut scope_query = db
        .prepare(
            "SELECT tool_name,required_scope FROM current_provider_tools
             WHERE (source_id,generation)=(?1,?2) ORDER BY tool_name",
        )
        .map_err(storage)?;
    let mut rows = query.query([]).map_err(storage)?;
    let mut result = Vec::new();
    while let Some(row) = rows.next().map_err(storage)? {
        let source: String = row.get(0).map_err(storage)?;
        let generation: i64 = row.get(1).map_err(storage)?;
        let expected: String = row.get(2).map_err(storage)?;
        let bytes: Vec<u8> = row.get(3).map_err(storage)?;
        let manifest = ProviderManifest::decode(&bytes).map_err(|_| CatalogError::Corrupt)?;
        if digest(&bytes).to_string() != expected
            || manifest.source_id() != source
            || manifest
                .canonical_json()
                .map_err(|_| CatalogError::Corrupt)?
                != bytes
        {
            return Err(CatalogError::Corrupt);
        }
        let observed = scope_query
            .query_map(params![source, generation], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(storage)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)?;
        if !observed
            .iter()
            .map(|(n, s)| (n.as_str(), s.as_str()))
            .eq(manifest
                .tools()
                .iter()
                .map(|tool| (tool.name(), label(tool.required_scope()))))
        {
            return Err(CatalogError::Corrupt);
        }
        let mut public: Value =
            serde_json::from_slice(&bytes).map_err(|_| CatalogError::Corrupt)?;
        let tools = public["tools"].take();
        result.push(json!({"source_id":source,"generation":generation,"tools":tools}));
    }
    Ok(result)
}

/// Read public declarations, tombstones and the ledger identity in one SQLite
/// snapshot. No executable, argv, private digest or evidence leaves this API.
pub fn provider_publication(
    path: &Path,
    limit: NonZeroU64,
) -> Result<remote_protocol::CatalogSnapshot, CatalogError> {
    snapshot(path, limit, publication)
}

impl WriterSession {
    /// Recheck the catalog under the existing exclusive writer lease. Keep
    /// this writer borrowed until the invocation boundary has completed.
    pub fn invocation_catalog(&self) -> Result<remote_protocol::CatalogSnapshot, CatalogError> {
        require_catalog(&self.ledger.db)?;
        publication(&self.ledger.db)
    }
}

fn publication(db: &Connection) -> Result<remote_protocol::CatalogSnapshot, CatalogError> {
        let installation: String = db
            .query_row("SELECT id FROM ledger_identity", [], |row| row.get(0))
            .map_err(storage)?;
        let mut active = read_active(db)?.into_iter().peekable();
        let mut query = db
            .prepare("SELECT source_id,generation,action FROM current_providers ORDER BY source_id")
            .map_err(storage)?;
        let mut rows = query.query([]).map_err(storage)?;
        let mut sources = Vec::new();
        let mut epoch = 0;
        while let Some(row) = rows.next().map_err(storage)? {
            let name: String = row.get(0).map_err(storage)?;
            let generation: i64 = row.get(1).map_err(storage)?;
            let action: String = row.get(2).map_err(storage)?;
            let item = if action == "activated" {
                let mut entry = active.next().ok_or(CatalogError::Corrupt)?;
                if entry["source_id"] != name {
                    return Err(CatalogError::Corrupt);
                }
                entry["active"] = json!(true);
                entry
            } else {
                json!({"source_id":name,"generation":generation,"active":false,"tools":[]})
            };
            epoch += generation;
            sources.push(item);
        }
        let raw = serde_json::to_vec(
            &json!({"version":1,"installation":installation,"epoch":epoch,"sources":sources}),
        )
        .map_err(storage)?;
        remote_protocol::CatalogSnapshot::decode(&raw).map_err(|error| match error {
            remote_protocol::CatalogWireError::Size => CatalogError::Ledger(LedgerError::Capacity),
            _ => CatalogError::Corrupt,
        })
}

#[cfg(all(test, target_os = "linux"))]
mod crash_tests;
