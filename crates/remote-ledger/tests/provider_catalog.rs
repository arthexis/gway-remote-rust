use remote_ledger::{
    CatalogError, LedgerError, WriterByteBudget, WriterSession, provider_catalog, provider_status,
};
use remote_protocol::ProviderManifest;
use serde_json::json;
use std::{
    fs,
    num::{NonZeroU32, NonZeroU64},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

struct Workspace(PathBuf);
impl Workspace {
    fn new() -> Self {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("gway-provider-{}-{time}", std::process::id()));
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
