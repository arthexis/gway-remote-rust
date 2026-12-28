#![cfg(unix)]

use remote_auth::{
    AuthError, AuthorizedPrincipal, CoreAccess, PrincipalOrigin, authorize_legacy_bearer,
};
use rusqlite::{Connection, params};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const NOW: i64 = 1_800_000_000;
const ROOT: &str = "0123456789abcdef01234567";
const LEAF: &str = "0123456789abcdef01234568";
const ROTATED: &str = "0123456789abcdef01234569";
const OPERATOR: &str = "0123456789abcdef01234560";
const ROOT_SECRET: &str = "mock_root__secret_";
const LEAF_SECRET: &str = "mock_child_secret";
const ROTATED_SECRET: &str = "mock_other_secret";
const ROOT_DIGEST: &str = "f31b60a59af24f9616fa468f1fb7abc896f4c5df625ef24ef3843c4c6d5469de";
const LEAF_DIGEST: &str = "64d15756cd22d5568aaef50a30f09d845a7eed2569f6557ec125762c22e216ae";
const ROTATED_DIGEST: &str = "b47dccb6847101288e49ad0f4c794d88935d647e382a4fb9c1e235c63428642e";
const MAX_DIGEST: &str = "85e62acd750c4eb56b7b6a1d66dca5bfaac5f062608a1a893410d0288936c09a";
const OVERSIZE_DIGEST: &str = "15eb95a462ee20bd91a415ae2d4aed341288186ddaa2b37908f7d592f0c3f85f";
const EMPTY_DIGEST: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

const CREDENTIALS: &str = "CREATE TABLE credentials (
    key_id TEXT PRIMARY KEY, digest BLOB NOT NULL, scope TEXT NOT NULL,
    expires_at INTEGER NOT NULL, revoked_at INTEGER)";
const DELEGATIONS: &str =
    "CREATE TABLE delegations (key_id TEXT PRIMARY KEY, parent_id TEXT NOT NULL)";
const OPERATOR_TABLES: &str = "CREATE TABLE operator_identity (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    principal TEXT NOT NULL UNIQUE, passkey_principal TEXT NOT NULL
); CREATE TABLE operator_credentials (
    key_id TEXT PRIMARY KEY, principal TEXT NOT NULL,
    FOREIGN KEY(key_id) REFERENCES credentials(key_id),
    FOREIGN KEY(principal) REFERENCES operator_identity(principal))";

struct Registry {
    directory: PathBuf,
    path: PathBuf,
    owner: u32,
}

impl Registry {
    fn create(create_sql: &str) -> (Self, Connection) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let temporary = std::env::temp_dir().canonicalize().unwrap();
        let directory = loop {
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let candidate = temporary.join(format!(
                "remote-auth-test-{}-{sequence}",
                std::process::id()
            ));
            match fs::DirBuilder::new().mode(0o700).create(&candidate) {
                Ok(()) => break candidate,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create private test directory: {error}"),
            }
        };
        let path = directory.join("synthetic.sqlite3");
        let writer = Connection::open(&path).unwrap();
        mode(&path, 0o640);
        writer.execute_batch(create_sql).unwrap();
        let owner = fs::metadata(&path).unwrap().uid();
        (
            Self {
                directory,
                path,
                owner,
            },
            writer,
        )
    }

    fn authorize(
        &self,
        id: &str,
        secret: &str,
        access: CoreAccess,
    ) -> Result<AuthorizedPrincipal, AuthError> {
        self.authorize_token(&format!("gwr_{id}_{secret}"), access)
    }

    fn authorize_token(
        &self,
        token: &str,
        access: CoreAccess,
    ) -> Result<AuthorizedPrincipal, AuthError> {
        authorize_legacy_bearer(&self.path, self.owner, token, access, NOW)
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.directory).unwrap();
    }
}

fn mode(path: &Path, value: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(value)).unwrap();
}

fn insert(writer: &Connection, id: &str, digest: &str, scope: &str) {
    writer
        .execute(
            "INSERT INTO credentials VALUES (?1, unhex(?2), ?3, ?4, NULL)",
            params![id, digest, scope, NOW + 300],
        )
        .unwrap();
}

fn link(writer: &Connection, child: &str, parent: &str) {
    writer
        .execute(
            "INSERT INTO delegations VALUES (?1, ?2)",
            params![child, parent],
        )
        .unwrap();
}

#[test]
fn console_only_legacy_store_accepts_the_original_secret_without_writing_it() {
    let (store, writer) = Registry::create(CREDENTIALS);
    insert(&writer, ROOT, ROOT_DIGEST, "gway:execute gway:read");
    drop(writer);

    let before = fs::read(&store.path).unwrap();
    for access in [CoreAccess::Read, CoreAccess::Execute] {
        let allowed = store.authorize(ROOT, ROOT_SECRET, access).unwrap();
        assert_eq!(allowed.id().to_string(), ROOT);
        assert_eq!(allowed.origin(), PrincipalOrigin::HistoricalRoot);
        assert_eq!(allowed.access(), access);
    }
    for (id, secret) in [(ROOT, "mock_root_secret_"), (LEAF, ROOT_SECRET)] {
        assert_eq!(
            store.authorize(id, secret, CoreAccess::Read),
            Err(AuthError::CredentialRejected)
        );
    }
    assert_eq!(fs::read(&store.path).unwrap(), before);
    assert_eq!(
        fs::read_dir(&store.directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>(),
        [store.path.file_name().unwrap()]
    );
    let reader =
        Connection::open_with_flags(&store.path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let objects: i64 = reader
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='table'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(objects, 1);
}

#[test]
fn token_format_and_length_are_checked_even_when_the_digest_would_match() {
    let (store, writer) = Registry::create(CREDENTIALS);
    insert(&writer, ROOT, MAX_DIGEST, "gway:read");
    insert(&writer, LEAF, OVERSIZE_DIGEST, "gway:read");
    insert(&writer, ROTATED, EMPTY_DIGEST, "gway:read");

    assert!(
        store
            .authorize(ROOT, &"x".repeat(256), CoreAccess::Read)
            .is_ok()
    );
    assert_eq!(
        store.authorize(ROOT, &"x".repeat(256), CoreAccess::Execute),
        Err(AuthError::ScopeDenied)
    );
    let invalid_tokens = [
        format!("gwr_{LEAF}_{}", "x".repeat(257)),
        format!("gwr_{ROTATED}_"),
        format!("gwr_{ROOT}_é"),
        format!("GWR_{ROOT}_{}", "x".repeat(256)),
        format!("gwr_{}_{}", ROOT.to_uppercase(), "x".repeat(256)),
        format!("gwr_{}_{}", &ROOT[..23], "x".repeat(256)),
        format!("gwr_{ROOT}"),
    ];
    for token in invalid_tokens {
        assert_eq!(
            store.authorize_token(&token, CoreAccess::Read),
            Err(AuthError::CredentialRejected)
        );
    }
}

#[test]
fn operator_mapping_survives_rotation_and_preserves_read_leaf_scope() {
    let (store, writer) = Registry::create(CREDENTIALS);
    writer.execute_batch(DELEGATIONS).unwrap();
    writer.execute_batch(OPERATOR_TABLES).unwrap();
    insert(&writer, ROOT, ROOT_DIGEST, "gway:execute");
    insert(&writer, LEAF, LEAF_DIGEST, "gway:read");
    insert(&writer, ROTATED, ROTATED_DIGEST, "gway:read");
    for id in [LEAF, ROTATED] {
        link(&writer, id, ROOT);
    }

    let original = store
        .authorize(LEAF, LEAF_SECRET, CoreAccess::Read)
        .unwrap();
    assert_eq!(original.id().to_string(), ROOT);
    assert_eq!(original.origin(), PrincipalOrigin::HistoricalRoot);
    writer
        .execute(
            "INSERT INTO operator_identity VALUES (1, ?1, ?2)",
            params![OPERATOR, "synthetic-passkey-label"],
        )
        .unwrap();
    writer
        .execute(
            "INSERT INTO operator_credentials VALUES (?1, ?2)",
            params![ROOT, OPERATOR],
        )
        .unwrap();
    let enrolled = store
        .authorize(LEAF, LEAF_SECRET, CoreAccess::Read)
        .unwrap();
    assert_eq!(enrolled.id().to_string(), OPERATOR);
    assert_eq!(enrolled.origin(), PrincipalOrigin::EnrolledOperator);
    assert_eq!(
        store.authorize(LEAF, LEAF_SECRET, CoreAccess::Execute),
        Err(AuthError::ScopeDenied)
    );

    writer
        .execute(
            "UPDATE credentials SET revoked_at=?1 WHERE key_id=?2",
            params![NOW, LEAF],
        )
        .unwrap();
    assert_eq!(
        store.authorize(LEAF, LEAF_SECRET, CoreAccess::Read),
        Err(AuthError::CredentialRejected)
    );
    assert_eq!(
        store.authorize(ROTATED, ROTATED_SECRET, CoreAccess::Read),
        Ok(enrolled)
    );

    writer
        .execute(
            "UPDATE credentials SET expires_at=?1 WHERE key_id=?2",
            params![NOW, ROOT],
        )
        .unwrap();
    assert_eq!(
        store.authorize(ROTATED, ROTATED_SECRET, CoreAccess::Read),
        Err(AuthError::LineageDenied)
    );
}

#[test]
fn mismatched_or_dangling_operator_mapping_cannot_be_historical_fallback() {
    let (store, writer) = Registry::create(CREDENTIALS);
    writer.execute_batch(DELEGATIONS).unwrap();
    writer.execute_batch(OPERATOR_TABLES).unwrap();
    insert(&writer, ROOT, ROOT_DIGEST, "gway:execute");
    writer.pragma_update(None, "foreign_keys", false).unwrap();
    writer
        .execute(
            "INSERT INTO operator_credentials VALUES (?1, ?2)",
            params![ROOT, OPERATOR],
        )
        .unwrap();
    assert_eq!(
        store.authorize(ROOT, ROOT_SECRET, CoreAccess::Read),
        Err(AuthError::InvalidOperatorBinding)
    );

    writer
        .execute(
            "INSERT INTO operator_identity VALUES (1, ?1, '')",
            [ROTATED],
        )
        .unwrap();
    assert_eq!(
        store.authorize(ROOT, ROOT_SECRET, CoreAccess::Read),
        Err(AuthError::InvalidOperatorBinding)
    );

    writer
        .execute("UPDATE operator_identity SET principal=?1", [OPERATOR])
        .unwrap();
    assert!(store.authorize(ROOT, ROOT_SECRET, CoreAccess::Read).is_ok());
    writer
        .execute(
            "UPDATE credentials SET scope='gway:read' WHERE key_id=?1",
            [ROOT],
        )
        .unwrap();
    assert_eq!(
        store.authorize(ROOT, ROOT_SECRET, CoreAccess::Read),
        Err(AuthError::InvalidOperatorBinding)
    );
}

#[test]
fn operator_tables_without_delegations_do_not_allow_historical_fallback() {
    let (store, writer) = Registry::create(CREDENTIALS);
    writer.execute_batch(OPERATOR_TABLES).unwrap();
    insert(&writer, ROOT, ROOT_DIGEST, "gway:execute");

    assert_eq!(
        store.authorize(ROOT, ROOT_SECRET, CoreAccess::Execute),
        Err(AuthError::RegistryUnavailable)
    );
}

#[test]
fn incomplete_operator_identity_is_rejected_even_without_a_mapping() {
    let (store, writer) = Registry::create(CREDENTIALS);
    writer.execute_batch(DELEGATIONS).unwrap();
    writer
        .execute_batch(
            "CREATE TABLE operator_identity (singleton INTEGER PRIMARY KEY CHECK(singleton=1));
             CREATE TABLE operator_credentials (key_id TEXT PRIMARY KEY, principal TEXT NOT NULL)",
        )
        .unwrap();
    insert(&writer, ROOT, ROOT_DIGEST, "gway:execute");

    assert_eq!(
        store.authorize(ROOT, ROOT_SECRET, CoreAccess::Execute),
        Err(AuthError::RegistryUnavailable)
    );
}

#[test]
fn incomplete_schemas_and_malformed_rows_fail_closed() {
    let (empty, _writer) = Registry::create("");
    assert_eq!(
        empty.authorize(ROOT, ROOT_SECRET, CoreAccess::Read),
        Err(AuthError::RegistryUnavailable)
    );

    for extra in [
        "CREATE TABLE operator_identity (singleton INTEGER, principal TEXT)",
        "CREATE TABLE operator_credentials (key_id TEXT, principal TEXT)",
        "CREATE VIEW delegations AS SELECT key_id, key_id AS parent_id FROM credentials",
        "CREATE TABLE delegations (key_id TEXT PRIMARY KEY)",
    ] {
        let (store, writer) = Registry::create(CREDENTIALS);
        insert(&writer, ROOT, ROOT_DIGEST, "gway:execute");
        writer.execute_batch(extra).unwrap();
        assert_eq!(
            store.authorize(ROOT, ROOT_SECRET, CoreAccess::Read),
            Err(AuthError::RegistryUnavailable),
            "{extra}"
        );
    }

    let (store, writer) = Registry::create(CREDENTIALS);
    writer.execute_batch(DELEGATIONS).unwrap();
    insert(&writer, ROOT, ROOT_DIGEST, "gway:execute");
    link(&writer, ROOT, "not-a-canonical-id");
    assert_eq!(
        store.authorize(ROOT, ROOT_SECRET, CoreAccess::Read),
        Err(AuthError::LineageDenied)
    );
    writer.execute("DELETE FROM delegations", []).unwrap();
    writer
        .execute("UPDATE credentials SET digest=X'00'", [])
        .unwrap();
    assert_eq!(
        store.authorize(ROOT, ROOT_SECRET, CoreAccess::Read),
        Err(AuthError::CredentialRejected)
    );
    writer
        .execute(
            "UPDATE credentials SET digest=unhex(?1), expires_at='not-an-instant'",
            [ROOT_DIGEST],
        )
        .unwrap();
    assert_eq!(
        store.authorize(ROOT, ROOT_SECRET, CoreAccess::Read),
        Err(AuthError::RegistryUnavailable)
    );

    let (duplicate, writer) = Registry::create(
        "CREATE TABLE credentials (key_id TEXT, digest BLOB, scope TEXT, expires_at INTEGER, revoked_at INTEGER)",
    );
    for _ in 0..2 {
        insert(&writer, ROOT, ROOT_DIGEST, "gway:execute");
    }
    assert_eq!(
        duplicate.authorize(ROOT, ROOT_SECRET, CoreAccess::Read),
        Err(AuthError::RegistryUnavailable)
    );
}

#[test]
fn rejects_missing_linked_or_insecure_registry_paths() {
    let (store, writer) = Registry::create(CREDENTIALS);
    insert(&writer, ROOT, ROOT_DIGEST, "gway:execute");
    let token = format!("gwr_{ROOT}_{ROOT_SECRET}");

    let missing = store.directory.join("missing.sqlite3");
    let file_link = store.directory.join("linked-file.sqlite3");
    symlink(&store.path, &file_link).unwrap();
    let directory_link = store.directory.join("linked-directory");
    symlink(&store.directory, &directory_link).unwrap();
    for path in [
        missing.clone(),
        file_link,
        directory_link.join(store.path.file_name().unwrap()),
        PathBuf::from("relative.sqlite3"),
    ] {
        assert_eq!(
            authorize_legacy_bearer(&path, store.owner, &token, CoreAccess::Read, NOW),
            Err(AuthError::RegistryUnavailable),
            "{path:?}"
        );
    }
    assert!(!missing.exists());
    assert_eq!(
        authorize_legacy_bearer(&store.path, store.owner ^ 1, &token, CoreAccess::Read, NOW),
        Err(AuthError::RegistryUnavailable)
    );
    for insecure_mode in [0o660, 0o644] {
        mode(&store.path, insecure_mode);
        assert_eq!(
            store.authorize(ROOT, ROOT_SECRET, CoreAccess::Read),
            Err(AuthError::RegistryUnavailable)
        );
    }
    mode(&store.path, 0o600);
    assert!(store.authorize(ROOT, ROOT_SECRET, CoreAccess::Read).is_ok());
    mode(&store.directory, 0o770);
    assert_eq!(
        store.authorize(ROOT, ROOT_SECRET, CoreAccess::Read),
        Err(AuthError::RegistryUnavailable)
    );
    mode(&store.directory, 0o750);
    assert!(store.authorize(ROOT, ROOT_SECRET, CoreAccess::Read).is_ok());
}

#[test]
fn reads_committed_wal_state_and_revalidates_revocation_without_changing_db_or_wal() {
    let (store, writer) = Registry::create(CREDENTIALS);
    let journal: String = writer
        .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
        .unwrap();
    assert_eq!(journal, "wal");
    writer.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    writer.execute_batch(DELEGATIONS).unwrap();
    insert(&writer, ROOT, ROOT_DIGEST, "gway:execute");
    insert(&writer, LEAF, LEAF_DIGEST, "gway:execute");
    link(&writer, LEAF, ROOT);

    let wal = store.path.with_file_name("synthetic.sqlite3-wal");
    let changed_bytes = || (fs::read(&store.path).unwrap(), fs::read(&wal).unwrap());
    let before = changed_bytes();
    assert!(!before.1.is_empty());
    assert_eq!(
        store
            .authorize(LEAF, LEAF_SECRET, CoreAccess::Execute)
            .unwrap()
            .id()
            .to_string(),
        ROOT
    );
    assert_eq!(changed_bytes(), before);

    writer
        .execute(
            "UPDATE credentials SET revoked_at=?1 WHERE key_id=?2",
            params![NOW, ROOT],
        )
        .unwrap();
    let after_revoke = changed_bytes();
    assert_ne!(before.1, after_revoke.1);
    assert_eq!(
        store.authorize(LEAF, LEAF_SECRET, CoreAccess::Execute),
        Err(AuthError::LineageDenied)
    );
    assert_eq!(changed_bytes(), after_revoke);
}
