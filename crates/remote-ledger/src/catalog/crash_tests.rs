//! A killed test process exercises real SQLite rollback-journal recovery.
use super::*;
use std::{
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    process::{Child, Command},
    thread,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

const STAGED_PATH: &str = "GWAY_CATALOG_CRASH_FIXTURE_PATH";
const PHASE: &str = "GWAY_CATALOG_CRASH_FIXTURE_PHASE";
const REGISTER_CHILD: &str = "catalog::crash_tests::catalog_registration_crash_child";
const UPGRADE_CHILD: &str = "catalog::crash_tests::catalog_upgrade_crash_child";

fn limit() -> NonZeroU64 {
    NonZeroU64::new(32 * 1024 * 1024).unwrap()
}

fn budget() -> WriterByteBudget {
    WriterByteBudget {
        admission_bytes: 16 * 1024 * 1024,
        database_bytes: limit().get(),
        spare_bytes: limit(),
    }
}

fn count() -> NonZeroU32 {
    NonZeroU32::new(100).unwrap()
}

fn manifest(revision: char) -> ProviderManifest {
    let raw = json!({
        "schema_version":1,"source_id":"example","revision":revision.to_string().repeat(40),
        "transport":{"type":"stdio","executable":"/opt/example/current/bin/provider",
            "argv":["/opt/example/current/bin/provider"],"executable_sha256":"a".repeat(64)},
        "tools":[{"name":"status","description":"Read the state","inputSchema":{"type":"object"}}]
    });
    ProviderManifest::decode(&serde_json::to_vec(&raw).unwrap()).unwrap()
}

fn evidence() -> Result<String, CatalogError> {
    Ok("synthetic-verified-artifact".to_owned())
}

fn wait_to_be_killed(directory: &Path) -> ! {
    fs::write(directory.join("ready"), b"ready").unwrap();
    // Bound the child lifetime even if the parent runner is terminated.
    thread::sleep(Duration::from_secs(45));
    panic!("crash parent did not terminate the fixture");
}

#[test]
fn catalog_registration_crash_child() {
    let Some(directory) = std::env::var_os(STAGED_PATH) else {
        return;
    };
    let directory = PathBuf::from(directory);
    let path = directory.join("ledger.sqlite");
    let mut session = WriterSession::open_bounded(&path, count(), budget()).unwrap();
    // Force dirty pages to spill into the main DB before COMMIT so the
    // parent can assert it genuinely observed a hot rollback journal.
    session
        .ledger
        .db
        .execute_batch("PRAGMA cache_size=1; PRAGMA cache_spill=1;")
        .unwrap();
    let mut checks = 0;
    let staged = std::env::var(PHASE).unwrap() == "staged";
    session
        .register_provider(&manifest('b'), 3, 200, || {
            checks += 1;
            if staged && checks == 2 {
                wait_to_be_killed(&directory);
            }
            evidence()
        })
        .unwrap();
    assert!(!staged);
    wait_to_be_killed(&directory);
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let scratch = Scratch(
            std::env::temp_dir().join(format!("gway-catalog-crash-{}-{now}", std::process::id())),
        );
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&scratch.0)
            .unwrap();
        scratch
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn start_child(dir: &Path, test: &str, phase: &str) -> ChildGuard {
    let marker = dir.join("ready");
    if marker.exists() {
        fs::remove_file(&marker).unwrap();
    }
    let mut child = ChildGuard(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env(STAGED_PATH, dir)
            .env(PHASE, phase)
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    while !marker.exists() {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "fixture exited early"
        );
        assert!(
            Instant::now() < deadline,
            "fixture did not reach its boundary"
        );
        thread::sleep(Duration::from_millis(20));
    }
    child
}

#[test]
fn catalog_process_death_recovers_old_or_committed_generation_without_partial_visibility() {
    let scratch = Scratch::new();
    let path = scratch.0.join("ledger.sqlite");
    let journal = scratch.0.join("ledger.sqlite-journal");
    let mut writer = WriterSession::create_catalog(&path, count(), budget()).unwrap();
    let identity = writer.ledger_id();
    writer
        .register_provider(&manifest('a'), 0, 90, evidence)
        .unwrap();
    writer.withdraw_provider("example", 1, 95).unwrap();
    writer
        .register_provider(&manifest('a'), 2, 100, evidence)
        .unwrap();
    let prior = writer.continuity_checkpoint().unwrap();
    drop(writer);

    let mut child = start_child(&scratch.0, REGISTER_CHILD, "staged");
    assert_eq!(
        WriterSession::open_bounded(&path, count(), budget()).err(),
        Some(LedgerError::WriterBusy)
    );
    assert!(provider_status(&path, limit(), "example").is_err());
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());
    recover_hot_fixture(&path, &journal, identity, VERSION);

    let reopened = WriterSession::open_bounded(&path, count(), budget()).unwrap();
    assert_eq!(reopened.continuity_checkpoint().unwrap(), prior);
    drop(reopened);
    assert_eq!(
        provider_status(&path, limit(), "example")
            .unwrap()
            .generation,
        3
    );

    let mut committed = start_child(&scratch.0, REGISTER_CHILD, "committed");
    committed.0.kill().unwrap();
    assert!(!committed.0.wait().unwrap().success());
    assert!(!journal.exists());
    let mut reopened = WriterSession::open_bounded(&path, count(), budget()).unwrap();
    assert_eq!(reopened.ledger_id(), identity);
    let before_retry = reopened.continuity_checkpoint().unwrap();
    let retry = reopened
        .register_provider(&manifest('b'), 3, 200, evidence)
        .unwrap();
    assert_eq!(retry.head.generation, 4);
    assert!(!retry.changed);
    assert_eq!(reopened.continuity_checkpoint().unwrap(), before_retry);
    let revisions: i64 = reopened
        .ledger
        .db
        .query_row("SELECT count(*) FROM provider_revisions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(revisions, 3);
}

fn schema_version(db: &Connection) -> i64 {
    db.pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

fn recover_hot_fixture(path: &Path, journal: &Path, identity: RequestId, source_schema: i64) {
    let raw = fs::read(journal).unwrap();
    assert_eq!(&raw[..8], &[0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]);
    assert!(provider_catalog(path, limit()).is_err());
    assert_eq!(
        WriterSession::open_bounded(path, count(), budget()).err(),
        Some(LedgerError::InvalidSchema)
    );

    // This test owns the complete disposable maintenance fence. Preserve the
    // crashed image and its journal before allowing normal SQLite recovery.
    let lease = writer::acquire(path, false).unwrap();
    let retained = path.with_file_name("crashed");
    fs::DirBuilder::new().mode(0o700).create(&retained).unwrap();
    fs::copy(path, retained.join("ledger.sqlite")).unwrap();
    fs::copy(journal, retained.join("ledger.sqlite-journal")).unwrap();
    assert_eq!(
        fs::read(retained.join("ledger.sqlite-journal")).unwrap(),
        raw
    );
    let recovered = open_file(path).unwrap();
    offline::check_integrity(&recovered).unwrap();
    let (recovered_id, _, _, _) = validate_schema(&recovered).unwrap();
    assert_eq!(recovered_id, identity);
    assert_eq!(schema_version(&recovered), source_schema);
    drop(recovered);
    assert!(!journal.exists());
    drop(lease);
}

#[test]
fn catalog_upgrade_crash_child() {
    let Some(directory) = std::env::var_os(STAGED_PATH).map(PathBuf::from) else {
        return;
    };
    let path = directory.join("ledger.sqlite");
    let backup = directory.join("backup.sqlite");
    let source = CatalogUpgradeSource::Profiled;
    let backup_db = offline::open_image(&backup, limit().get()).unwrap().0;
    let (ledger_id, _, _, _) = validate_schema(&backup_db).unwrap();
    drop(backup_db);
    let upgrade = CatalogUpgrade {
        source,
        backup: &backup,
        baseline: WriterContinuity {
            ledger_id,
            image_sha256: digest(&fs::read(&backup).unwrap()),
        },
    };
    let staged = std::env::var(PHASE).unwrap() == "staged";
    assert!(
        WriterSession::upgrade_catalog_inner(
            &path,
            count(),
            budget(),
            upgrade,
            |db| db
                .execute_batch("PRAGMA cache_size=1; PRAGMA cache_spill=1;")
                .unwrap(),
            |tx| {
                assert_eq!(schema_version(tx), source.target_schema());
                assert!(current(tx, "example").unwrap().is_none());
                if staged {
                    wait_to_be_killed(&directory);
                }
            },
        )
        .unwrap()
    );
    assert!(!staged);
    wait_to_be_killed(&directory);
}

#[test]
fn catalog_upgrade_process_death_preserves_source_or_complete_target_and_backup() {
    let scratch = Scratch::new();
    let path = scratch.0.join("ledger.sqlite");
    let backup = scratch.0.join("backup.sqlite");
    let journal = scratch.0.join("ledger.sqlite-journal");
    let writer = WriterSession::create_bounded_profiled(&path, count(), budget()).unwrap();
    let baseline = writer.continuity_checkpoint().unwrap();
    let source = CatalogUpgradeSource::Profiled;
    fs::copy(&path, &backup).unwrap();
    let original = fs::read(&backup).unwrap();
    drop(writer);

    let mut child = start_child(&scratch.0, UPGRADE_CHILD, "staged");
    assert_eq!(
        WriterSession::open_bounded(&path, count(), budget()).err(),
        Some(LedgerError::WriterBusy)
    );
    assert!(provider_catalog(&path, limit()).is_err());
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());
    recover_hot_fixture(&path, &journal, baseline.ledger_id, source.source_schema());
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read(&backup).unwrap(), original);
    assert_eq!(
        provider_catalog(&path, limit()),
        Err(CatalogError::Unsupported)
    );

    let mut committed = start_child(&scratch.0, UPGRADE_CHILD, "committed");
    committed.0.kill().unwrap();
    assert!(!committed.0.wait().unwrap().success());
    assert!(!journal.exists());
    let db = open_file(&path).unwrap();
    assert_eq!(schema_version(&db), source.target_schema());
    assert_eq!(validate_schema(&db).unwrap().0, baseline.ledger_id);
    drop(db);
    assert!(provider_catalog(&path, limit()).unwrap().is_empty());
    let committed_image = fs::read(&path).unwrap();
    let upgrade = CatalogUpgrade {
        source,
        backup: &backup,
        baseline,
    };
    assert!(!WriterSession::upgrade_catalog(&path, count(), budget(), upgrade).unwrap());
    assert_eq!(fs::read(&path).unwrap(), committed_image);
    assert_eq!(fs::read(&backup).unwrap(), original);
}
