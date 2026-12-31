//! Offline request corpus only. Input is a protected, standalone SQLite
//! backup supplied by the operator, never a serving gateway connection.
use super::*;
mod installation;
mod maintenance;
pub use installation::verify_offline_installation_identity;
pub use maintenance::LegacyMaintenance;
use rusqlite::{Row, limits::Limit};

#[derive(Clone, Copy)]
pub struct LegacyLimits {
    pub records: NonZeroU32,
    pub source_bytes: u64,
    pub export_bytes: u64,
    /// Main database pages only. Allow separate space for SQLite journaling.
    pub staging_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LegacyManifest {
    pub records: u32,
    pub bytes: u64,
    pub sha256: Sha256Digest,
}

fn invalid<T>(_: T) -> LedgerError {
    LedgerError::InvalidSchema
}

pub(super) fn standalone(path: &Path) -> Result<(), LedgerError> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match fs::symlink_metadata(name) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Err(LedgerError::InvalidSchema),
        }
    }
    Ok(())
}

// Exact projection schema of the pinned Python request family. Advisory
// diagnostics and periodic probes do not establish request transitions.
fn check_tables(db: &Connection, limit: u32) -> Result<[u32; 4], LedgerError> {
    let mut counts = [0; 4];
    const TABLES: [(&str, &str); 4] = [
        (
            "requests",
            concat!(
                "request_id,node,principal,host_key_sha256,command_sha256,",
                "command,expires_at,state,created_at,updated_at"
            ),
        ),
        (
            "request_runtime_profile",
            "request_id,profile,seconds,dispatch_allowed,memory_max_bytes",
        ),
        ("request_runtime_rejection", "request_id,reason"),
        ("request_runtime_expiry", "request_id,reason"),
    ];
    for (i, (table, names)) in TABLES.into_iter().enumerate() {
        let ordinary: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_list
             WHERE schema='main' AND name=?1 AND type='table')",
                [table],
                |r| r.get(0),
            )
            .map_err(invalid)?;
        if !ordinary {
            return Err(LedgerError::InvalidSchema);
        }
        let columns: String = db
            .query_row(
                "SELECT group_concat(name, ',' ORDER BY cid) FROM pragma_table_xinfo(?1)
             HAVING min(hidden=0 AND pk=(cid=0) AND type=CASE
                 WHEN name IN ('seconds','dispatch_allowed','memory_max_bytes')
                 THEN 'INTEGER' ELSE 'TEXT' END)",
                [table],
                |r| r.get(0),
            )
            .map_err(invalid)?;
        if columns != names {
            return Err(LedgerError::InvalidSchema);
        }
        counts[i] = db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .map_err(invalid)?;
        if counts[i] > limit {
            return Err(LedgerError::Capacity);
        }
    }
    if counts[0] == 0 {
        return Err(LedgerError::InvalidSchema);
    }
    Ok(counts)
}

const JOIN: &str = "SELECT r.request_id,r.principal,r.node,r.host_key_sha256,r.command_sha256,
    r.command,r.created_at,r.expires_at,r.updated_at,r.state,
    p.request_id,p.profile,p.seconds,p.memory_max_bytes,p.dispatch_allowed,
    j.request_id,j.reason,e.request_id,e.reason
    FROM requests r
    LEFT JOIN request_runtime_profile p ON p.request_id COLLATE BINARY=r.request_id
    LEFT JOIN request_runtime_rejection j ON j.request_id COLLATE BINARY=r.request_id
    LEFT JOIN request_runtime_expiry e ON e.request_id COLLATE BINARY=r.request_id
    ORDER BY r.request_id COLLATE BINARY";

fn project(row: &Row<'_>, counts: &mut [u32; 4]) -> Result<RequestSnapshot, LedgerError> {
    let field = |i: usize| row.get_ref(i).map_err(invalid)?.as_str().map_err(invalid);
    let mut present = |i: usize, index: usize| -> Result<bool, LedgerError> {
        let exists = row
            .get_ref(i)
            .map_err(invalid)?
            .as_str_or_null()
            .map_err(invalid)?
            .is_some();
        if exists {
            if field(i)? != field(0)? {
                return Err(LedgerError::InvalidSchema);
            }
            counts[index] += 1;
        }
        Ok(exists)
    };
    let profile = if present(10, 1)? {
        Some(LegacyProfileRow {
            name: field(11)?,
            seconds: row.get(12).map_err(invalid)?,
            memory_max_bytes: row.get(13).map_err(invalid)?,
            dispatch_allowed: row.get(14).map_err(invalid)?,
        })
    } else {
        None
    };
    let rejection = present(15, 2)?.then(|| field(16)).transpose()?;
    let expiry = present(17, 3)?.then(|| field(18)).transpose()?;
    project_legacy_request(LegacyRequestRow {
        request_id: field(0)?,
        principal: field(1)?,
        node: field(2)?,
        host_key_sha256: field(3)?,
        command_sha256: field(4)?,
        command: field(5)?,
        created_at: field(6)?,
        expires_at: field(7)?,
        updated_at: field(8)?,
        state: field(9)?,
        profile,
        rejection,
        expiry,
        kind_evidence: LegacyKindEvidence::InferExecution,
    })
    .map_err(invalid)
}

// Versioned verification export, not a restore image. The legacy digest
// already binds the private command, node, principal, key and wire profile.
fn canonical(s: &RequestSnapshot) -> Result<Vec<u8>, LedgerError> {
    let b = s.binding();
    let mut line = serde_json::to_vec(&(
        "gway-requests-v1",
        b.owner.request_id(),
        kind_storage(b.owner.kind()),
        b.payload_digest,
        b.storage_profile_id(),
        s.created_at,
        s.expires_at,
        s.updated_at,
        s.state.as_storage(),
        s.worker_evidence.as_storage(),
    ))
    .map_err(storage)?;
    line.push(b'\n');
    Ok(line)
}

pub(super) fn check_image(path: &Path, limit: u64) -> Result<u64, LedgerError> {
    let size = validate_file(path)?.len();
    if size > limit {
        return Err(LedgerError::Capacity);
    }
    standalone(path)?;
    // A WAL-mode backup could require SQLite to create sidecars even on
    // a read-only connection. Require a finalized rollback-mode image.
    let mut header = [0; 20];
    std::io::Read::read_exact(&mut fs::File::open(path).map_err(storage)?, &mut header)
        .map_err(invalid)?;
    if header[18..] != [1, 1] {
        return Err(LedgerError::InvalidSchema);
    }
    Ok(size)
}

pub(super) fn open_image(path: &Path, limit: u64) -> Result<(Connection, u64), LedgerError> {
    let size = check_image(path, limit)?;
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(storage)?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, 16384)
        .map_err(storage)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY;")
        .map_err(storage)?;
    Ok((db, size))
}

pub(super) fn page_bytes(tx: &Connection) -> Result<u64, LedgerError> {
    let bytes: i64 = tx
        .query_row(
            "SELECT page_count*page_size FROM pragma_page_count,pragma_page_size",
            [],
            |r| r.get(0),
        )
        .map_err(invalid)?;
    u64::try_from(bytes).map_err(invalid)
}

pub(super) fn check_size(tx: &Connection, size: u64) -> Result<(), LedgerError> {
    if page_bytes(tx)? != size {
        return Err(LedgerError::InvalidSchema);
    }
    Ok(())
}

pub(super) fn check_integrity(tx: &Connection) -> Result<(), LedgerError> {
    let integrity: String = tx
        .query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))
        .map_err(invalid)?;
    if integrity != "ok" {
        return Err(LedgerError::InvalidSchema);
    }
    Ok(())
}

fn scan(
    path: &Path,
    limits: LegacyLimits,
    verify_integrity: bool,
    mut visit: impl FnMut(&RequestSnapshot, &[u8]) -> Result<(), LedgerError>,
) -> Result<LegacyManifest, LedgerError> {
    let (mut db, size) = open_image(path, limits.source_bytes)?;
    let tx = db.transaction().map_err(storage)?;
    check_size(&tx, size)?;
    if verify_integrity {
        check_integrity(&tx)?;
    }
    let expected = check_tables(&tx, limits.records.get())?;
    let mut stmt = tx.prepare(JOIN).map_err(invalid)?;
    let mut rows = stmt.query([]).map_err(invalid)?;
    let mut seen = [0; 4];
    let mut previous = None;
    let mut hash = Sha256::new();
    let mut bytes = 0u64;
    while let Some(row) = rows.next().map_err(invalid)? {
        if seen[0] >= expected[0] {
            return Err(LedgerError::InvalidSchema);
        }
        let s = project(row, &mut seen)?;
        let id = s.binding.owner.request_id();
        if previous.is_some_and(|last| last >= id) {
            return Err(LedgerError::InvalidSchema);
        }
        previous = Some(id);
        seen[0] += 1;
        let line = canonical(&s)?;
        bytes += line.len() as u64;
        if bytes > limits.export_bytes {
            return Err(LedgerError::Capacity);
        }
        hash.update(&line);
        visit(&s, &line)?;
    }
    // Each joined ID occurs once. Any associated row left out is an orphan.
    if seen != expected {
        return Err(LedgerError::InvalidSchema);
    }
    Ok(LegacyManifest {
        records: seen[0],
        bytes,
        sha256: Sha256Digest::from_bytes(hash.finalize().into()),
    })
}

/// Stream protected verification JSONL. Discard the entire sink on error.
/// Retain the manifest independently from the backup before staging.
pub fn export_legacy_requests(
    path: &Path,
    limits: LegacyLimits,
    mut sink: impl std::io::Write,
) -> Result<LegacyManifest, LedgerError> {
    let manifest = scan(path, limits, false, |_, line| {
        sink.write_all(line).map_err(storage)
    })?;
    sink.flush().map_err(storage)?;
    Ok(manifest)
}

pub(super) fn cap_pages(db: &Connection, bytes: u64) -> Result<(), LedgerError> {
    let page_size: u32 = db
        .pragma_query_value(None, "page_size", |r| r.get(0))
        .map_err(storage)?;
    let pages = (bytes / u64::from(page_size)).min(u64::from(u32::MAX) - 1);
    if pages == 0 {
        return Err(LedgerError::Capacity);
    }
    let actual: u32 = db
        .query_row(&format!("PRAGMA max_page_count={pages}"), [], |r| r.get(0))
        .map_err(storage)?;
    if u64::from(actual) > pages {
        return Err(LedgerError::Capacity);
    }
    Ok(())
}

/// Populate a new database in a dedicated offline directory. The destination
/// remains bound to its canonical path. Never install it or enable dispatch.
/// An interrupted attempt can leave an uninitialized file. Never adopt it.
pub fn stage_legacy_requests(
    source: &Path,
    destination: &Path,
    expected: LegacyManifest,
    limits: LegacyLimits,
) -> Result<(), LedgerError> {
    let canonical = separate_paths(source, destination)?;
    let _lease = writer::acquire(destination, true)?;
    Ledger::initialize_bound(
        destination,
        Some(&canonical),
        Some(limits.staging_bytes),
        false,
        |db| {
            let observed = scan(source, limits, false, |s, _| {
                insert_binding(db, &s.binding, s.created_at, s.expires_at)?;
                let id = s.binding.owner.request_id();
                db.execute(
                    "INSERT INTO request_events VALUES (?1,1,?2,?3,0,?4,'legacy_import',NULL)",
                    params![
                        id.to_string(),
                        s.state.as_storage(),
                        s.worker_evidence.as_storage(),
                        s.updated_at
                    ],
                )
                .map_err(storage)?;
                let stored = lookup(db, id)?.ok_or(LedgerError::InvalidSchema)?;
                if stored != *s {
                    return Err(LedgerError::BindingMismatch);
                }
                load_private_payload(db, &stored)?;
                Ok(())
            })?;
            if observed != expected {
                return Err(LedgerError::BindingMismatch);
            }
            validate_schema(db)?;
            Ok(())
        },
    )?;
    Ok(())
}

fn separate_paths(source: &Path, destination: &Path) -> Result<String, LedgerError> {
    validate_file(source)?;
    let canonical = writer::writer_path(destination)?;
    if source
        .parent()
        .ok_or(LedgerError::Storage)?
        .canonicalize()
        .map_err(storage)?
        == Path::new(&canonical).parent().ok_or(LedgerError::Storage)?
    {
        return Err(LedgerError::Storage);
    }
    standalone(destination)?;
    Ok(canonical)
}
