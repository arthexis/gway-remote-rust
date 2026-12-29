use super::{KEY, PLAINTEXT, Scratch, worker_reconciliation::ordinary_peer};
use remote_ledger::{
    ClaimOutcome, LedgerError, LedgerState, LegacyLimits, LegacyManifest, WorkerEvidence,
    WriterSession, export_legacy_requests, stage_legacy_requests,
};
use remote_protocol::{RequestId, StartRejection, TerminalState};
use rusqlite::{Connection, params};
use std::{fs, io, num::NonZeroU32, path::Path};

// Independent Python json.dumps(..., ensure_ascii=False, separators=(",", ":"))
// vectors for the pinned _digest, followed by the normalized v1 tuples and LF.
const HASHES: [&str; 3] = [
    "9b2a3d99572622e9c0d89157c4a1ca41438273d47c0c21641810aa222987866b",
    "71fe336f23a28c2aa0c31f7d378242321d5d6e8bb394f206189e5df40e1b344c",
    "a07b12b5fe366fbdb867bbdc616e1d623deb4e2219dfe9b0d0f28fc9f643d42e",
];
fn trusted() -> LegacyManifest {
    LegacyManifest {
        records: 3,
        bytes: 542,
        sha256: "7ecaa85af9520103822a0791fc952efd0cde711a73d3636bc79fd41b34a992cc"
            .parse()
            .unwrap(),
    }
}
fn limits(source: &Path) -> LegacyLimits {
    LegacyLimits {
        records: NonZeroU32::new(3).unwrap(),
        source_bytes: fs::metadata(source).unwrap().len(),
        export_bytes: 542,
        staging_bytes: 1024 * 1024,
    }
}
fn rid(n: u128) -> RequestId {
    RequestId::from_bytes(n.to_be_bytes())
}

fn backup() -> Scratch {
    let dir = Scratch::new();
    let path = dir.ledger();
    let db = Connection::open(&path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    db.execute_batch("CREATE TABLE requests(request_id TEXT PRIMARY KEY,node TEXT,principal TEXT,
        host_key_sha256 TEXT,command_sha256 TEXT,command TEXT,expires_at TEXT,state TEXT,
        created_at TEXT,updated_at TEXT);
        CREATE TABLE request_runtime_profile(request_id TEXT PRIMARY KEY,profile TEXT,seconds INTEGER,
        dispatch_allowed INTEGER,memory_max_bytes INTEGER);
        CREATE TABLE request_runtime_rejection(request_id TEXT PRIMARY KEY,reason TEXT);
        CREATE TABLE request_runtime_expiry(request_id TEXT PRIMARY KEY,reason TEXT);").unwrap();
    for (i, state) in [(3, "failed"), (1, "uncertain"), (2, "dispatching")] {
        db.execute("INSERT INTO requests VALUES(?1,'test-node-a','000000000000000000000001',?2,?3,?4,
            '1970-01-01T05:30:00.123456+05:30',?5,'1969-12-31T23:59:59.999999Z','1969-12-31T20:00:00.000001-04:00')",
            params![rid(i).to_string(), KEY, HASHES[i as usize-1], PLAINTEXT, state]).unwrap();
    }
    db.execute("INSERT INTO request_runtime_profile VALUES(?1,'standard',300,0,134217728),(?2,'extended',900,0,1073741824)",
        params![rid(2).to_string(),rid(3).to_string()]).unwrap();
    dir
}

#[test]
fn canonical_export_and_private_staging_preserve_uncertainty_across_restart() {
    let source = backup();
    let path = source.ledger();
    let before = fs::read(&path).unwrap();
    let budget = limits(&path);
    let mut output = Vec::new();
    assert_eq!(
        export_legacy_requests(&path, budget, &mut output),
        Ok(trusted())
    );
    assert_eq!(output.len(), 542);
    let text = String::from_utf8(output).unwrap();
    assert!(text.ends_with('\n'));
    assert_eq!(text.lines().count(), 3);
    for secret in [
        KEY,
        PLAINTEXT,
        "test-node-a",
        r#""000000000000000000000001""#,
    ] {
        assert!(!text.contains(secret));
    }
    let destination = Scratch::new();
    let target = destination.ledger();
    stage_legacy_requests(&path, &target, trusted(), budget).unwrap();
    let staged = fs::read(&target).unwrap();
    for _ in 0..2 {
        let mut session = WriterSession::open_existing(&target, budget.records).unwrap();
        for (i, state) in [
            (1, LedgerState::Uncertain),
            (2, LedgerState::Dispatching),
            (3, LedgerState::Terminal(TerminalState::Failed)),
        ] {
            let row = session.get(rid(i)).unwrap().unwrap();
            assert_eq!(row.state(), state);
            assert_eq!(
                row.worker_evidence(),
                if i == 3 {
                    WorkerEvidence::HistoricalTerminal
                } else {
                    WorkerEvidence::None
                }
            );
            assert_eq!(
                (row.created_at(), row.expires_at(), row.updated_at()),
                (-1, 123456, 1)
            );
            assert_eq!(row.legacy_exit_code(), None);
            assert!(!row.cancel_requested());
            assert_eq!(
                row.binding().payload_digest().to_string(),
                HASHES[i as usize - 1]
            );
            assert_eq!(
                row.binding().profile().map(|p| p.version().number()),
                [None, Some(2), Some(3)][i as usize - 1]
            );
            assert!(
                matches!(session.claim(row.binding(),2).unwrap(), ClaimOutcome::Prior(prior) if prior==row)
            );
            assert!(!format!("{row:?}").contains(PLAINTEXT));
        }
        assert_eq!(
            session
                .private_payload(&ordinary_peer(), rid(1))
                .unwrap()
                .as_str(),
            PLAINTEXT
        );
    }
    let db =
        Connection::open_with_flags(&target, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let history:i64=db.query_row("SELECT count(*) FROM request_events WHERE event_no=1 AND origin='legacy_import' AND legacy_exit_code IS NULL AND cancel_requested=0",[],|r|r.get(0)).unwrap();
    assert_eq!(history, 3);
    assert_eq!(
        db.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))
        .unwrap(),
        0
    );
    drop(db);
    assert!(stage_legacy_requests(&path, &target, trusted(), budget).is_err());
    assert_eq!(fs::read(&target).unwrap(), staged);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read_dir(&source.0).unwrap().count(), 1);
}

#[test]
fn a_second_scan_rejects_drift_even_when_the_new_export_has_the_same_length() {
    let dir = backup();
    let path = dir.ledger();
    let budget = limits(&path);
    let prior = export_legacy_requests(&path, budget, io::sink()).unwrap();
    Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE requests SET updated_at='1970-01-01T00:00:00.000002Z' WHERE state='failed'",
            [],
        )
        .unwrap();
    let changed = export_legacy_requests(&path, budget, io::sink()).unwrap();
    assert_eq!(prior.bytes, changed.bytes);
    assert_ne!(prior.sha256, changed.sha256);
    for wrong in [
        prior,
        LegacyManifest {
            records: 2,
            ..changed
        },
        LegacyManifest {
            bytes: 541,
            ..changed
        },
    ] {
        let dest = Scratch::new();
        assert_eq!(
            stage_legacy_requests(&path, &dest.ledger(), wrong, budget),
            Err(LedgerError::BindingMismatch)
        );
        assert!(WriterSession::open_existing(&dest.ledger(), budget.records).is_err());
        let db = Connection::open(dest.ledger()).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r
                .get::<_, u32>(0))
                .unwrap(),
            0
        );
    }
}

#[test]
fn byte_and_record_limits_apply_to_the_whole_corpus() {
    let source = backup();
    let path = source.ledger();
    let budget = limits(&path);
    for small in [
        LegacyLimits {
            records: NonZeroU32::new(2).unwrap(),
            ..budget
        },
        LegacyLimits {
            source_bytes: budget.source_bytes - 1,
            ..budget
        },
        LegacyLimits {
            export_bytes: 541,
            ..budget
        },
    ] {
        let mut output = Vec::new();
        assert_eq!(
            export_legacy_requests(&path, small, &mut output),
            Err(LedgerError::Capacity)
        );
        assert!(output.len() as u64 <= small.export_bytes);
        let target = Scratch::new();
        assert!(stage_legacy_requests(&path, &target.ledger(), trusted(), small).is_err());
        assert!(WriterSession::open_existing(&target.ledger(), budget.records).is_err());
    }
    let target = Scratch::new();
    let small = LegacyLimits {
        staging_bytes: 4096,
        ..budget
    };
    assert!(stage_legacy_requests(&path, &target.ledger(), trusted(), small).is_err());
    assert!(WriterSession::open_existing(&target.ledger(), budget.records).is_err());
}

#[test]
fn malformed_rows_and_orphans_never_produce_a_manifest_or_openable_stage() {
    for change in [
        "INSERT INTO request_runtime_rejection VALUES(NULL,'capacity_or_admission')",
        "INSERT INTO request_runtime_expiry VALUES('missing','dispatch_deadline_exhausted')",
        "INSERT INTO request_runtime_rejection SELECT request_id,NULL FROM requests WHERE state='failed'",
        "UPDATE request_runtime_profile SET dispatch_allowed=1",
        "UPDATE request_runtime_profile SET memory_max_bytes=134217728 WHERE profile='extended'",
        "UPDATE requests SET principal='000000000000000000000002'",
        "UPDATE requests SET node='test-node-b'",
        "UPDATE requests SET host_key_sha256=lower(hex(zeroblob(32)))",
        "UPDATE requests SET command='altered'",
        "UPDATE requests SET command=CAST(x'ff' AS TEXT)",
        "UPDATE requests SET command=zeroblob(20000)",
        "UPDATE requests SET request_id=NULL WHERE state='uncertain'",
        "UPDATE requests SET state='running'",
        "UPDATE requests SET updated_at='1970-01-01T00:00:00.0000010001Z'",
        "CREATE TABLE copied AS SELECT * FROM requests; DROP TABLE requests; ALTER TABLE copied RENAME TO requests; INSERT INTO requests SELECT * FROM requests",
    ] {
        let dir = backup();
        let path = dir.ledger();
        Connection::open(&path)
            .unwrap()
            .execute_batch(change)
            .unwrap();
        let before = fs::read(&path).unwrap();
        let budget = LegacyLimits {
            export_bytes: 4096,
            ..limits(&path)
        };
        let err = export_legacy_requests(&path, budget, io::sink()).unwrap_err();
        assert!(!format!("{err:?} {err}").contains(PLAINTEXT));
        let dest = Scratch::new();
        assert!(
            stage_legacy_requests(&path, &dest.ledger(), trusted(), budget).is_err(),
            "{change}"
        );
        assert!(WriterSession::open_existing(&dest.ledger(), budget.records).is_err());
        assert_eq!(fs::read(path).unwrap(), before);
    }
}

#[test]
fn only_correlated_rejection_or_expiry_changes_the_meaning_of_failed() {
    let dir = backup();
    let path = dir.ledger();
    let db = Connection::open(&path).unwrap();
    db.execute_batch("UPDATE requests SET state='failed';
        INSERT INTO request_runtime_expiry SELECT request_id,'dispatch_deadline_exhausted' FROM request_runtime_profile WHERE profile='extended';
        INSERT INTO request_runtime_rejection SELECT request_id,'capacity_or_admission' FROM requests WHERE request_id NOT IN (SELECT request_id FROM request_runtime_expiry)").unwrap();
    let budget = LegacyLimits {
        export_bytes: 4096,
        ..limits(&path)
    };
    let expected = export_legacy_requests(&path, budget, io::sink()).unwrap();
    let dest = Scratch::new();
    stage_legacy_requests(&path, &dest.ledger(), expected, budget).unwrap();
    let session = WriterSession::open_existing(&dest.ledger(), budget.records).unwrap();
    for (i, state) in [
        (1, LedgerState::Rejected(StartRejection::CapacityExhausted)),
        (
            2,
            LedgerState::Rejected(StartRejection::CapacityOrAdmission),
        ),
        (3, LedgerState::ExpiredBeforeDispatch),
    ] {
        let row = session.get(rid(i)).unwrap().unwrap();
        assert_eq!(row.state(), state);
        assert_eq!(row.worker_evidence(), WorkerEvidence::None);
    }
    db.execute("INSERT INTO request_runtime_rejection SELECT request_id,'capacity_or_admission' FROM request_runtime_expiry",[]).unwrap();
    assert!(export_legacy_requests(&path, budget, io::sink()).is_err());
}

#[test]
fn destination_is_exclusive_and_standalone_input_is_required() {
    let source = backup();
    let path = source.ledger();
    let budget = limits(&path);
    let dest = Scratch::new();
    let lease = WriterSession::create_new(&dest.0.join("active"), budget.records).unwrap();
    assert_eq!(
        stage_legacy_requests(&path, &dest.ledger(), trusted(), budget),
        Err(LedgerError::WriterBusy)
    );
    assert!(!dest.ledger().exists());
    drop(lease);
    assert!(stage_legacy_requests(&path, &source.0.join("copy"), trusted(), budget).is_err());
    for suffix in ["-journal", "-wal", "-shm"] {
        let side = source.0.join(format!("ledger.sqlite{suffix}"));
        fs::write(&side, b"synthetic").unwrap();
        assert!(export_legacy_requests(&path, budget, io::sink()).is_err());
        assert_eq!(fs::read(&side).unwrap(), b"synthetic");
        fs::remove_file(side).unwrap();
    }
    let db = Connection::open(&path).unwrap();
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    drop(db);
    assert!(export_legacy_requests(&path, limits(&path), io::sink()).is_err());
    assert_eq!(fs::read_dir(&source.0).unwrap().count(), 1);
}

#[test]
fn export_failure_cannot_attest_to_a_partial_or_unflushed_stream() {
    struct Sink {
        remaining: usize,
    }
    impl io::Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let count = self.remaining.min(bytes.len());
            self.remaining -= count;
            Ok(count)
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other(PLAINTEXT))
        }
    }
    let source = backup();
    let path = source.ledger();
    for remaining in [180, 542] {
        let error = export_legacy_requests(&path, limits(&path), Sink { remaining }).unwrap_err();
        assert_eq!(error, LedgerError::Storage);
        assert!(!format!("{error:?} {error}").contains(PLAINTEXT));
    }
}

#[test]
fn late_invalid_row_rolls_back_earlier_rows_and_private_payloads() {
    let dir = backup();
    let path = dir.ledger();
    Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE requests SET command='changed' WHERE state='failed'",
            [],
        )
        .unwrap();
    let mut output = Vec::new();
    let budget = limits(&path);
    assert!(export_legacy_requests(&path, budget, &mut output).is_err());
    assert_eq!(output.iter().filter(|&&v| v == b'\n').count(), 2);
    let dest = Scratch::new();
    assert!(stage_legacy_requests(&path, &dest.ledger(), trusted(), budget).is_err());
    assert!(WriterSession::open_existing(&dest.ledger(), budget.records).is_err());
    let bytes = fs::read(dest.ledger()).unwrap();
    assert!(
        !bytes
            .windows(PLAINTEXT.len())
            .any(|w| w == PLAINTEXT.as_bytes())
    );
}

#[test]
fn truncated_or_extended_backup_cannot_pass_the_page_count_check() {
    let source = backup();
    let path = source.ledger();
    let original = fs::read(&path).unwrap();
    for length in [19, original.len() - 1, original.len() + 1] {
        let mut bytes = original.clone();
        bytes.resize(length, 0);
        fs::write(&path, &bytes).unwrap();
        assert!(export_legacy_requests(&path, limits(&path), io::sink()).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[cfg(unix)]
#[test]
fn aliases_and_exposed_permissions_fail_closed() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let source = backup();
    let path = source.ledger();
    let budget = limits(&path);
    let other = Scratch::new();
    let alias = other.ledger();
    symlink(&path, &alias).unwrap();
    assert!(export_legacy_requests(&alias, budget, io::sink()).is_err());
    assert!(stage_legacy_requests(&path, &alias, trusted(), budget).is_err());
    fs::remove_file(&alias).unwrap();
    fs::hard_link(&path, &alias).unwrap();
    assert!(export_legacy_requests(&path, budget, io::sink()).is_err());
    fs::remove_file(alias).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(export_legacy_requests(&path, budget, io::sink()).is_err());
}

#[path = "maintenance.rs"]
mod maintenance;
