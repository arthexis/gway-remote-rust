use super::*;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const DDL: &str = "CREATE TABLE requests(request_id TEXT PRIMARY KEY, principal TEXT,
    created_at TEXT, state TEXT, command TEXT)";
const NOON: &str = "2026-12-28T12:00:00+00:00";

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let clock = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("gway-audit-{}-{clock}-{id}", std::process::id()));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&directory).unwrap();
        Self(directory)
    }

    fn path(&self) -> PathBuf {
        self.0.join("legacy.sqlite")
    }

    fn create(&self) -> Connection {
        self.create_with_schema(DDL)
    }

    fn create_with_schema(&self, schema: &str) -> Connection {
        let db = Connection::open(self.path()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(self.path(), fs::Permissions::from_mode(0o600)).unwrap();
        }
        db.execute_batch(schema).unwrap();
        db
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn dates() -> (Date, Date) {
    (
        Date::from_ordinal_date(2026, 362).unwrap(),
        Date::from_ordinal_date(2026, 363).unwrap(),
    )
}

fn insert(db: &Connection, row: i64, date: &str, state: &str, shell: &str) {
    db.execute(
        "INSERT INTO requests(rowid,request_id,principal,created_at,state,command)
        VALUES(?1,?2,'private-principal',?3,?4,?5)",
        params![row, format!("private-request-{row}"), date, state, shell],
    )
    .unwrap();
}

fn report(fixture: &Fixture) -> Value {
    let (start, end) = dates();
    legacy_snapshot_report(&fixture.path(), start, end).unwrap()
}

fn shape(shell: &str) -> classifier::Shape {
    classifier::analyze(
        &mut classifier::parser(),
        shell.as_bytes(),
        Instant::now() + Duration::from_secs(1),
    )
}

#[test]
fn audit_lexical_forms_preserve_dataflow_and_control() {
    for (command, sequence, steps, reducibility) in [
        (
            "cd /fixture && git 'x&&y' && gh status",
            "and_chain",
            "2",
            "stop_candidate",
        ),
        (
            "git status\ngh status",
            "continuation_list",
            "2",
            "shell_or_manual_review",
        ),
        (
            "cat file | grep value > result",
            "single",
            "1",
            "shell_or_manual_review",
        ),
        (
            "test -f x && cat file || echo missing",
            "mixed_conditional",
            "3",
            "shell_or_manual_review",
        ),
        (
            "cat <<EOF\nid; ls\nEOF",
            "opaque",
            "unknown",
            "complex_or_unknown",
        ),
        (
            "for x in a b; do id; done",
            "opaque",
            "unknown",
            "complex_or_unknown",
        ),
        ("id & ls", "opaque", "unknown", "complex_or_unknown"),
        ("echo $(id); ls", "opaque", "unknown", "complex_or_unknown"),
        (
            "set -eu; PWD=/tmp; git status; gh status",
            "setup_unknown",
            "unknown",
            "complex_or_unknown",
        ),
        (
            "sudo -n id && ls",
            "and_chain",
            "2",
            "shell_or_manual_review",
        ),
    ] {
        let result = shape(command);
        assert_eq!(
            (result.sequence, result.steps, result.candidate),
            (sequence, steps, reducibility),
            "{command}"
        );
    }
    assert_eq!(shape("id '").outcome, "parser_error");
    assert_eq!(shape("id\0").outcome, "invalid_encoding");
    assert!(shape("cat a | grep x > b").features.contains("redirection"));
}

#[test]
fn audit_outputs_only_closed_tags_with_minimum_combination_count() {
    let fixture = Fixture::new();
    let db = fixture.create();
    for id in 1..=5 {
        insert(
            &db,
            id,
            NOON,
            "succeeded",
            "git 'private-command' && gh status",
        );
    }
    insert(
        &db,
        6,
        NOON,
        "private-state",
        "cat x; my_private_tool 'private-argument'",
    );
    insert(&db, 7, NOON, "failed", "deployment:private-service");
    drop(db);
    let before = fs::read(fixture.path()).unwrap();
    let result = report(&fixture);
    assert_eq!(result["counts"]["in_window"], 7);
    assert_eq!(result["counts"]["legacy_shell_candidates"], 6);
    assert_eq!(result["counts"]["ambiguous_deployment_prefix"], 1);
    assert_eq!(result["family_combinations"], json!([[["git", "gh"], 5]]));
    assert_eq!(result["omitted_combination_requests"], 1);
    assert!(result.to_string().contains("unknown"));
    assert!(!result.to_string().contains("private"));
    assert_eq!(before, fs::read(fixture.path()).unwrap());
}

#[test]
fn audit_dates_preserve_microseconds_and_normalize_offsets() {
    let fixture = Fixture::new();
    let db = fixture.create();
    for (row, at) in [
        (1, "2026-12-27T23:59:59.999999Z"),
        (2, "2026-12-28T23:59:59.999999+00:00"),
        (3, "2026-12-29T00:00:00+00:00"),
        (4, "2026-12-29T00:59:59.999999+01:00"),
        (5, "private-invalid-date"),
    ] {
        insert(&db, row, at, "succeeded", "id");
    }
    drop(db);
    let result = report(&fixture);
    assert_eq!(result["counts"]["in_window"], 2);
    assert_eq!(result["counts"]["unattributed_created_at"], 1);
    assert!(!result.to_string().contains("private-invalid-date"));
}

#[test]
fn audit_keyset_boundary_includes_extreme_rowids_and_fails_on_caps() {
    let fixture = Fixture::new();
    let db = fixture.create();
    for row in [i64::MIN, -3, 0, 7, i64::MAX] {
        insert(&db, row, NOON, "succeeded", "id");
    }
    let (start, end) = dates();
    let now = Instant::now();
    let counts = scan(&db, start, end, now + Duration::from_secs(1), 5, 2, &|| {
        Ok(())
    })
    .unwrap();
    assert_eq!(counts.scanned, 5);
    assert_eq!(counts.in_window, 5);
    assert_eq!(
        scan(&db, start, end, now + Duration::from_secs(1), 4, 2, &|| Ok(
            ()
        ))
        .err(),
        Some(LedgerError::Capacity)
    );
    assert_eq!(
        scan(&db, start, end, now, 5, 2, &|| Ok(())).err(),
        Some(LedgerError::Capacity)
    );
}

#[test]
fn audit_counts_overlong_and_non_utf8_without_exposing_value() {
    let fixture = Fixture::new();
    let db = fixture.create();
    insert(
        &db,
        1,
        NOON,
        "expired_before_dispatch",
        &"private".repeat(10_000),
    );
    insert(&db, 2, NOON, "uncertain", "placeholder");
    db.execute(
        "UPDATE requests SET command=CAST(x'ff' AS TEXT) WHERE rowid=2",
        [],
    )
    .unwrap();
    drop(db);
    let result = report(&fixture);
    assert_eq!(
        result["parser"],
        json!({"command_limit": 1, "invalid_encoding": 1})
    );
    assert!(!result.to_string().contains("private"));
}

#[test]
fn audit_rejects_wal_sidecars_views_and_invalid_window() {
    let fixture = Fixture::new();
    let db = fixture.create();
    let (start, end) = dates();
    assert_eq!(
        legacy_snapshot_report(&fixture.path(), end, start),
        Err(LedgerError::InvalidDeadline)
    );
    db.execute_batch(
        "ALTER TABLE requests RENAME TO records; CREATE VIEW requests AS SELECT * FROM records;",
    )
    .unwrap();
    assert_eq!(
        legacy_snapshot_report(&fixture.path(), start, end),
        Err(LedgerError::InvalidSchema)
    );
    db.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    assert_eq!(
        legacy_snapshot_report(&fixture.path(), start, end),
        Err(LedgerError::InvalidSchema)
    );
}

#[cfg(unix)]
#[test]
fn audit_rejects_permissions_and_aliases() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let fixture = Fixture::new();
    fixture.create();
    let (start, end) = dates();
    fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(legacy_snapshot_report(&fixture.path(), start, end).is_err());
    fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&fixture.0, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(legacy_snapshot_report(&fixture.path(), start, end).is_err());
    fs::set_permissions(&fixture.0, fs::Permissions::from_mode(0o700)).unwrap();
    let alias = fixture.0.join("alias");
    symlink(fixture.path(), &alias).unwrap();
    assert!(legacy_snapshot_report(&alias, start, end).is_err());
    fs::hard_link(fixture.path(), fixture.0.join("hardlink")).unwrap();
    assert!(legacy_snapshot_report(&fixture.path(), start, end).is_err());
}

#[test]
fn audit_pages_observe_one_snapshot_despite_a_concurrent_commit() {
    let fixture = Fixture::new();
    let writer = fixture.create();
    writer.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    for row in 1..=3 {
        insert(&writer, row, NOON, "succeeded", "id");
    }
    let mut reader =
        Connection::open_with_flags(fixture.path(), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let tx = reader.transaction().unwrap();
    let count: u32 = tx
        .query_row("SELECT count(*) FROM requests", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 3);
    insert(&writer, 4, NOON, "succeeded", "git status && gh status");
    writer
        .execute("UPDATE requests SET command='git status && gh status'", [])
        .unwrap();
    let (start, end) = dates();
    let until = Instant::now() + Duration::from_secs(1);
    let snapshot = scan(&tx, start, end, until, 5, 1, &|| Ok(())).unwrap();
    assert_eq!(snapshot.syntax.get("single"), Some(&3));
    tx.rollback().unwrap();
    let new = scan(&reader, start, end, until, 5, 1, &|| Ok(())).unwrap();
    assert_eq!(new.syntax.get("and_chain"), Some(&4));
}

#[test]
fn audit_retains_ambiguous_setup_outside_eligible_demand() {
    let fixture = Fixture::new();
    let db = fixture.create();
    for (i, (command, flag)) in [
        ("export; git status", "env_prefix"),
        ("export X=value && git status && gh status", "env_prefix"),
        ("set -eu && git status && gh status", "set_prefix"),
        ("set; git status", "set_prefix"),
        ("PWD=/tmp; git status", "pwd_prefix"),
        ("X=value; git status", "assignment_prefix"),
        ("cd /tmp; git status", "cwd_prefix"),
        ("cd /tmp && git status || gh status", "cwd_prefix"),
    ]
    .into_iter()
    .enumerate()
    {
        let shape = shape(command);
        assert!(shape.features.contains(flag), "{command}");
        assert!(shape.features.contains("setup_review"), "{command}");
        assert_eq!(shape.sequence, "setup_unknown", "{command}");
        assert_eq!(shape.steps, "unknown", "{command}");
        assert_eq!(shape.candidate, "complex_or_unknown", "{command}");
        assert!(shape.families.is_empty(), "{command}");
        insert(&db, i as i64 + 1, NOON, "succeeded", command);
    }
    insert(&db, 9, NOON, "succeeded", "git status; gh status");
    insert(
        &db,
        10,
        NOON,
        "succeeded",
        "cd /tmp && git status && gh status",
    );
    let report = report(&fixture);
    assert_eq!(
        report["sequence"],
        json!({"setup_unknown":8,"continuation_list":1,"and_chain":1})
    );
    assert_eq!(report["steps"], json!({"unknown":8,"2":2}));
    assert_eq!(
        report["reducibility"],
        json!({"complex_or_unknown":8,"shell_or_manual_review":1,"stop_candidate":1})
    );
}

#[test]
fn audit_rejects_case_insensitive_declared_rowid_aliases_before_paging() {
    for alias in ["RoWiD", "_RoWiD_", "OiD"] {
        let fixture = Fixture::new();
        let db = fixture.create_with_schema(&format!(
            "CREATE TABLE requests(request_id TEXT PRIMARY KEY, principal TEXT,
             created_at TEXT, state TEXT, command TEXT, {alias} INTEGER DEFAULT 7)"
        ));
        for id in 1..=PAGE + 3 {
            db.execute(
                "INSERT INTO requests(request_id, created_at, state, command)
                VALUES (?1, ?2, 'succeeded', 'id')",
                params![id.to_string(), NOON],
            )
            .unwrap();
        }
        let (start, end) = dates();
        assert_eq!(
            legacy_snapshot_report(&fixture.path(), start, end),
            Err(LedgerError::InvalidSchema),
            "{alias}"
        );
    }
}

#[test]
fn audit_accepts_pinned_python_requests_schema_and_preserves_pages() {
    // requests table DDL from watchtower_exec_transport.py at Python
    // 0731157f7281f8be82d7766f3c5ebc1bc39cd50f. Payloads are synthetic.
    let fixture = Fixture::new();
    let db = fixture.create_with_schema(
        "CREATE TABLE IF NOT EXISTS requests (
        request_id TEXT PRIMARY KEY,
        node TEXT NOT NULL,
        principal TEXT NOT NULL,
        host_key_sha256 TEXT NOT NULL,
        command_sha256 TEXT NOT NULL,
        command TEXT NOT NULL,
        expires_at TEXT NOT NULL,
        state TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
    )",
    );
    for id in 1..=PAGE * 2 + 3 {
        // Timestamp/state/command are intentionally identical across both
        // page boundaries. Request IDs sort in reverse of storage order.
        db.execute(
            "INSERT INTO requests VALUES
            (?1,'fixture','fixture',?2,?2,'git status && gh status',?3,'succeeded',?3,?3)",
            params![format!("{:032x}", u32::MAX - id), "0".repeat(64), NOON],
        )
        .unwrap();
    }
    let total = PAGE * 2 + 3;
    let report = report(&fixture);
    assert_eq!(report["counts"]["scanned"], total);
    assert_eq!(report["sequence"]["and_chain"], total);
    assert_eq!(
        report["family_combinations"],
        json!([[["git", "gh"], total]])
    );
}
