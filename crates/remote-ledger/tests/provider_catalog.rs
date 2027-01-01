use remote_auth::{RequestKind, RequestOwner};
use remote_ledger::{
    CatalogError, CatalogUpgrade, CatalogUpgradeSource, ClaimOutcome, LedgerError, LedgerState,
    RequestBinding, ReserveOutcome, WriterByteBudget, WriterContinuity, WriterSession,
    provider_catalog, provider_status,
};
use remote_protocol::{ProviderManifest, RequestId, Sha256Digest, ShellCommand};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    num::{NonZeroU32, NonZeroU64},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

struct Workspace(PathBuf);
impl Workspace {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "gway-provider-{}-{time}-{sequence}",
            std::process::id()
        ));
        let mut dir = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dir.mode(0o700);
        }
        dir.create(&path).unwrap();
        Self(path)
    }

    fn image(&self) -> PathBuf {
        self.0.join("ledger.sqlite")
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn bytes() -> NonZeroU64 {
    NonZeroU64::new(32 * 1024 * 1024).unwrap()
}

fn budget() -> WriterByteBudget {
    WriterByteBudget {
        admission_bytes: 16 * 1024 * 1024,
        database_bytes: bytes().get(),
        spare_bytes: bytes(),
    }
}

fn count() -> NonZeroU32 {
    NonZeroU32::new(100).unwrap()
}

fn manifest(revision: char, description: &str) -> ProviderManifest {
    let raw = json!({
        "schema_version":1,"source_id":"example","revision":revision.to_string().repeat(40),
        "transport":{"type":"stdio","executable":"/opt/example/current/bin/provider",
            "argv":["/opt/example/current/bin/provider","test-private-argv"],"executable_sha256":"a".repeat(64)},
        "tools":[{"name":"status","description":description,"inputSchema":{"type":"object"},
                  "annotations":{"readOnlyHint":true}}]
    });
    ProviderManifest::decode(&serde_json::to_vec(&raw).unwrap()).unwrap()
}

fn evidence() -> Result<String, CatalogError> {
    Ok("synthetic-private-artifact".to_owned())
}

#[test]
fn provider_generations_are_idempotent_and_retirement_does_not_remove_history() {
    let dir = Workspace::new();
    let path = dir.image();
    let mut writer = WriterSession::create_catalog(&path, count(), budget()).unwrap();
    let first = manifest('a', "Read the state");
    let second = manifest('b', "Read the current state");
    let initial = writer.register_provider(&first, 0, 120, evidence).unwrap();
    assert!(initial.changed);
    assert_eq!(initial.head.generation, 1);
    assert_eq!(
        WriterSession::open_bounded(&path, count(), budget()).err(),
        Some(LedgerError::WriterBusy)
    );
    let replay = writer.register_provider(&first, 0, 130, evidence).unwrap();
    assert!(!replay.changed);
    assert_eq!(replay.head, initial.head);
    assert_eq!(
        writer
            .register_provider(&manifest('a', "Changed description"), 1, 130, evidence)
            .err(),
        Some(CatalogError::Conflict)
    );
    assert_eq!(
        writer.register_provider(&second, 0, 130, evidence).err(),
        Some(CatalogError::Conflict)
    );
    assert_eq!(
        writer
            .register_provider(&second, 1, 130, evidence)
            .unwrap()
            .head
            .generation,
        2
    );
    assert_eq!(
        writer.withdraw_provider("example", 1, 140).err(),
        Some(CatalogError::Conflict)
    );
    assert_eq!(
        writer
            .withdraw_provider("example", 2, 140)
            .unwrap()
            .head
            .generation,
        3
    );
    assert!(!writer.withdraw_provider("example", 2, 140).unwrap().changed);
    assert!(provider_catalog(&path, bytes()).unwrap().is_empty());
    assert_eq!(
        provider_status(&path, bytes(), "example")
            .unwrap()
            .generation,
        3
    );
    drop(writer);

    let mut reopened = WriterSession::open_bounded(&path, count(), budget()).unwrap();
    assert_eq!(
        reopened
            .register_provider(&first, 3, 150, evidence)
            .unwrap()
            .head
            .generation,
        4
    );
    drop(reopened);
    let catalog = provider_catalog(&path, bytes()).unwrap();
    assert_eq!(catalog[0]["tools"][0]["description"], "Read the state");
    let text = serde_json::to_string(&catalog).unwrap();
    assert!(!text.contains("test-private-argv"));
    assert!(!text.contains("synthetic-private-artifact"));
    let db = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM provider_revisions", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        3
    );
    assert!(
        db.execute("UPDATE provider_events SET action='activated'", [])
            .is_err()
    );
    assert!(
        db.execute(
            "INSERT OR REPLACE INTO providers VALUES (1,1,'example')",
            []
        )
        .is_err()
    );
    assert!(db.execute("DELETE FROM provider_revisions", []).is_err());
}

#[test]
fn provider_registration_rolls_back_all_rows_if_evidence_changes_before_commit() {
    let dir = Workspace::new();
    let path = dir.image();
    let mut writer = WriterSession::create_catalog(&path, count(), budget()).unwrap();
    let candidate = manifest('a', "Test failed publication");
    let mut checks = 0;
    assert_eq!(
        writer
            .register_provider(&candidate, 0, 100, || {
                checks += 1;
                Ok(format!("test-evidence-{checks}"))
            })
            .err(),
        Some(CatalogError::Evidence)
    );
    drop(writer);
    assert_eq!(
        provider_status(&path, bytes(), "example")
            .unwrap()
            .generation,
        0
    );
    let db = rusqlite::Connection::open(&path).unwrap();
    for table in [
        "providers",
        "provider_revisions",
        "provider_tools",
        "provider_events",
    ] {
        let count: i64 = db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0, "{table}");
    }
}

#[test]
fn provider_catalog_refuses_existing_legacy_shape_without_mutating_it() {
    let dir = Workspace::new();
    let path = dir.image();
    drop(WriterSession::create_bounded(&path, count(), budget()).unwrap());
    let original = fs::read(&path).unwrap();
    assert_eq!(
        WriterSession::create_catalog(&path, count(), budget()).err(),
        Some(LedgerError::AlreadyExists)
    );
    let mut writer = WriterSession::open_bounded(&path, count(), budget()).unwrap();
    assert_eq!(
        writer
            .register_provider(&manifest('a', "Legacy"), 0, 100, evidence)
            .err(),
        Some(CatalogError::Unsupported)
    );
    drop(writer);
    assert_eq!(
        provider_catalog(&path, bytes()).err(),
        Some(CatalogError::Unsupported)
    );
    assert_eq!(fs::read(&path).unwrap(), original);
}

fn open_upgrade_fixture(source: CatalogUpgradeSource, dir: &Workspace) -> RequestId {
    let path = dir.image();
    let writer = if source == CatalogUpgradeSource::Profiled {
        WriterSession::create_bounded_profiled(&path, count(), budget()).unwrap()
    } else {
        WriterSession::create_bounded(&path, count(), budget()).unwrap()
    };
    let id = writer.ledger_id();
    drop(writer);

    let db = rusqlite::Connection::open(&path).unwrap();
    db.pragma_update(None, "foreign_keys", true).unwrap();
    if source == CatalogUpgradeSource::Base {
        // Supplemental version 10 fixture. Its exact shape is verified by
        // both the old reader and the upgrader, independent of this setup.
        db.execute_batch(
            "DROP TRIGGER linux_output_expire;
             DROP TABLE linux_private_output;
             PRAGMA user_version=10;",
        )
        .unwrap();
    }
    let profile = if source == CatalogUpgradeSource::Profiled {
        "'profiled','standard-v2'"
    } else {
        "'ordinary',NULL"
    };
    let (kind, profile) = profile.split_once(',').unwrap();
    db.execute_batch(&format!(
        "INSERT INTO requests VALUES (
             '0123456789abcdef0123456789abcdef','000000000000000000000001','lab','{}',{kind},'{}',1,500,{profile},0,0);
         INSERT INTO request_payloads VALUES ('0123456789abcdef0123456789abcdef','test command',NULL);
         INSERT INTO request_events VALUES (
             '0123456789abcdef0123456789abcdef',1,'reserved','none',0,1,'reservation',NULL),
             ('0123456789abcdef0123456789abcdef',2,'succeeded','terminal_result',0,2,'worker',0);",
        "a".repeat(64), "b".repeat(64)
    )).unwrap();
    if source != CatalogUpgradeSource::Base {
        db.execute_batch(
            "INSERT INTO linux_private_output VALUES (
                 '0123456789abcdef0123456789abcdef',2,100,X'4142',X'',0);",
        )
        .unwrap();
    }
    id
}

type TableRows = (String, Vec<Vec<rusqlite::types::Value>>);

fn ledger_rows(path: &std::path::Path) -> Vec<TableRows> {
    let db = rusqlite::Connection::open(path).unwrap();
    let mut objects = db.prepare(
        "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'provider%' ORDER BY name"
    ).unwrap();
    let tables = objects.query_map([], |r| r.get::<_, String>(0)).unwrap();
    tables
        .map(|table| {
            let table = table.unwrap();
            let mut query = db
                .prepare(&format!("SELECT * FROM {table} ORDER BY 1,2"))
                .unwrap_or_else(|_| {
                    db.prepare(&format!("SELECT * FROM {table} ORDER BY 1"))
                        .unwrap()
                });
            let columns = query.column_count();
            let rows = query
                .query_map([], |row| (0..columns).map(|i| row.get(i)).collect())
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            (table, rows)
        })
        .collect()
}

#[test]
fn catalog_upgrade_preserves_each_exact_source_shape_and_backup() {
    for source in [
        CatalogUpgradeSource::Base,
        CatalogUpgradeSource::NativeOutput,
        CatalogUpgradeSource::Profiled,
    ] {
        let dir = Workspace::new();
        let path = dir.image();
        let identity = open_upgrade_fixture(source, &dir);
        let original = fs::read(&path).unwrap();
        let expected_rows = ledger_rows(&path);
        let backup_dir = Workspace::new();
        let backup = backup_dir.image();
        fs::copy(&path, &backup).unwrap();
        let baseline = WriterContinuity {
            ledger_id: identity,
            image_sha256: Sha256Digest::from_bytes(Sha256::digest(&original).into()),
        };
        let upgrade = CatalogUpgrade {
            source,
            backup: &backup,
            baseline,
        };

        let held = WriterSession::open_bounded(&path, count(), budget()).unwrap();
        assert_eq!(
            WriterSession::upgrade_catalog(&path, count(), budget(), upgrade),
            Err(CatalogError::Ledger(LedgerError::WriterBusy))
        );
        let request = "0123456789abcdef0123456789abcdef".parse().unwrap();
        let expected_receipt = held.get(request).unwrap().unwrap();
        drop(held);
        assert!(WriterSession::upgrade_catalog(&path, count(), budget(), upgrade).unwrap());
        assert_eq!(ledger_rows(&path), expected_rows);
        let mut upgraded = WriterSession::open_bounded(&path, count(), budget()).unwrap();
        assert_eq!(upgraded.ledger_id(), identity);
        assert_eq!(upgraded.get(request).unwrap(), Some(expected_receipt));
        assert_eq!(
            upgraded.supports_linux_resources(),
            source == CatalogUpgradeSource::Profiled
        );
        upgraded
            .register_provider(&manifest('a', "After upgrade"), 0, 110, evidence)
            .unwrap();
        drop(upgraded);
        let committed = fs::read(&path).unwrap();
        assert!(!WriterSession::upgrade_catalog(&path, count(), budget(), upgrade).unwrap());
        assert_eq!(fs::read(&path).unwrap(), committed);
        assert_eq!(fs::read(&backup).unwrap(), original);
        assert_eq!(ledger_rows(&backup), expected_rows);
    }
}

#[test]
fn catalog_upgrade_refuses_unknown_shape_pending_work_and_wrong_backup() {
    let source = CatalogUpgradeSource::NativeOutput;
    let dir = Workspace::new();
    let path = dir.image();
    let identity = open_upgrade_fixture(source, &dir);
    let other = Workspace::new();
    let backup = other.image();
    let check = |error| {
        let original = fs::read(&path).unwrap();
        fs::copy(&path, &backup).unwrap();
        let upgrade = CatalogUpgrade {
            source,
            backup: &backup,
            baseline: WriterContinuity {
                ledger_id: identity,
                image_sha256: Sha256Digest::from_bytes(Sha256::digest(&original).into()),
            },
        };
        assert_eq!(
            WriterSession::upgrade_catalog(&path, count(), budget(), upgrade),
            Err(error)
        );
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(fs::read(&backup).unwrap(), original);
    };
    let db = rusqlite::Connection::open(&path).unwrap();
    db.pragma_update(None, "user_version", 99).unwrap();
    check(CatalogError::Ledger(LedgerError::InvalidSchema));
    db.pragma_update(None, "user_version", 11).unwrap();
    db.execute_batch(
        "INSERT INTO requests SELECT '1123456789abcdef0123456789abcdef',principal,node,host_key,
             kind,payload_digest,created_at,expires_at,profile_id,become_requested,context_requested
             FROM requests;
         INSERT INTO request_payloads VALUES ('1123456789abcdef0123456789abcdef','other test command',NULL);
         INSERT INTO request_events VALUES (
             '1123456789abcdef0123456789abcdef',1,'reserved','none',0,1,'reservation',NULL);",
    ).unwrap();
    drop(db);
    check(CatalogError::NotQuiescent);
    let original = fs::read(&path).unwrap();
    assert_eq!(
        WriterSession::upgrade_catalog(
            &path,
            count(),
            budget(),
            CatalogUpgrade {
                source,
                backup: &backup,
                baseline: WriterContinuity {
                    ledger_id: identity,
                    image_sha256: Sha256Digest::from_bytes([0; 32]),
                }
            },
        ),
        Err(CatalogError::Evidence)
    );
    assert_eq!(fs::read(&path).unwrap(), original);
}

fn reserve_pending(writer: &mut WriterSession) -> RequestBinding {
    let owner = RequestOwner::from_trusted_ledger(
        "0123456789abcdef0123456789abcdef".parse().unwrap(),
        "000000000000000000000001".parse().unwrap(),
        "lab".parse().unwrap(),
        "a".repeat(64).parse().unwrap(),
        RequestKind::OrdinaryExecution,
    );
    let request = RequestBinding::execution(
        owner,
        &ShellCommand::new("test command".into()).unwrap(),
        None,
    )
    .unwrap();
    assert!(matches!(
        writer.reserve(&request, 100, 200).unwrap(),
        ReserveOutcome::Inserted(_)
    ));
    request
}

#[test]
fn catalog_changes_preserve_pending_event_pages_and_exact_retries_still_work() {
    let dir = Workspace::new();
    let path = dir.image();
    let mut writer = WriterSession::create_catalog(&path, count(), budget()).unwrap();
    let first = manifest('a', "First");
    let other = manifest('b', "Second");
    writer.register_provider(&first, 0, 100, evidence).unwrap();
    let request = reserve_pending(&mut writer);
    drop(writer);

    let page: u32 = rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_query_value(None, "page_size", |row| row.get(0))
        .unwrap();
    let page = u64::from(page);
    let used = fs::metadata(&path).unwrap().len();
    let tight = WriterByteBudget {
        admission_bytes: used + page,
        database_bytes: used + 2 * page,
        ..budget()
    };
    let mut writer = WriterSession::open_bounded(&path, count(), tight).unwrap();
    let checkpoint = writer.continuity_checkpoint().unwrap();
    assert!(
        !writer
            .register_provider(&first, 0, 110, evidence)
            .unwrap()
            .changed
    );
    assert_eq!(
        writer.register_provider(&other, 1, 110, evidence).err(),
        Some(CatalogError::Ledger(LedgerError::Capacity))
    );
    assert_eq!(
        writer.withdraw_provider("example", 1, 110).err(),
        Some(CatalogError::Ledger(LedgerError::Capacity))
    );
    assert_eq!(writer.continuity_checkpoint().unwrap(), checkpoint);

    let ClaimOutcome::Prior(terminal) = writer.claim(&request, 200).unwrap() else {
        panic!("expired reservation must complete without dispatch");
    };
    assert_eq!(terminal.state(), LedgerState::ExpiredBeforeDispatch);
    assert!(writer.withdraw_provider("example", 1, 210).unwrap().changed);
    assert_eq!(
        writer.get(request.owner().request_id()).unwrap(),
        Some(terminal)
    );
}

#[test]
fn catalog_changes_check_disk_reservation_even_when_no_extra_page_is_needed() {
    let dir = Workspace::new();
    let path = dir.image();
    let mut writer = WriterSession::create_catalog(&path, count(), budget()).unwrap();
    let first = manifest('a', "First");
    let other = manifest('b', "Second");
    writer.register_provider(&first, 0, 100, evidence).unwrap();
    let request = reserve_pending(&mut writer);
    drop(writer);

    let unavailable = WriterByteBudget {
        spare_bytes: NonZeroU64::new(u64::MAX).unwrap(),
        ..budget()
    };
    let mut writer = WriterSession::open_bounded(&path, count(), unavailable).unwrap();
    let checkpoint = writer.continuity_checkpoint().unwrap();
    assert!(
        !writer
            .register_provider(&first, 0, 110, evidence)
            .unwrap()
            .changed
    );
    assert_eq!(
        writer.register_provider(&other, 1, 110, evidence).err(),
        Some(CatalogError::Ledger(LedgerError::Capacity))
    );
    assert_eq!(
        writer.withdraw_provider("example", 1, 110).err(),
        Some(CatalogError::Ledger(LedgerError::Capacity))
    );
    assert_eq!(writer.continuity_checkpoint().unwrap(), checkpoint);
    assert!(
        matches!(writer.claim(&request, 200).unwrap(), ClaimOutcome::Prior(row) if row.state() == LedgerState::ExpiredBeforeDispatch)
    );
    drop(writer);

    let mut writer = WriterSession::open_bounded(&path, count(), budget()).unwrap();
    writer.withdraw_provider("example", 1, 210).unwrap();
    drop(writer);
    let mut writer = WriterSession::open_bounded(&path, count(), unavailable).unwrap();
    let checkpoint = writer.continuity_checkpoint().unwrap();
    assert!(!writer.withdraw_provider("example", 1, 220).unwrap().changed);
    assert_eq!(writer.continuity_checkpoint().unwrap(), checkpoint);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "only inside the isolated Ansibler consumer lab"]
fn seed_ansibler_ledger() {
    use std::os::unix::fs::DirBuilderExt;

    let path = std::env::current_dir().unwrap().join("legacy");
    fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
    let dir = Workspace(path);
    open_upgrade_fixture(CatalogUpgradeSource::NativeOutput, &dir);
    // The next process must open the same canonical writer path.
    std::mem::forget(dir);
}
