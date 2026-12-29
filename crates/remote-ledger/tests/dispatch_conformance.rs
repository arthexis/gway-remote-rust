use remote_auth::{RequestKind, RequestOwner};
use remote_ledger::{
    ClaimOutcome, DispatchClaim, DispatchEvidence, Ledger, LedgerError, LedgerState,
    RequestBinding, RequestSnapshot, ReserveOutcome,
};
use remote_protocol::{
    ExecutionProfile, ProfileBinding, ProfileWireVersion, RequestId, ShellCommand, StartRejection,
};
use rusqlite::{Connection, OpenFlags};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Barrier,
    atomic::{AtomicUsize, Ordering},
};
use std::thread;

const PLAINTEXT: &str = "SYNTHETIC_LEDGER_PLAINTEXT_8fbc2a";
const DIGEST: &str = "0dd93098e37e814446714f706a179b879b286d886b0cc622dca06589d8bd2647";
const KEY: &str = "fd402ac7ad9a6773405d0b0137b47086e0088c1b345617b1cb15040aa70dcf4e";
const ORDINARY: RequestKind = RequestKind::OrdinaryExecution;
const PROFILED: RequestKind = RequestKind::ProfiledExecution;
const DEPLOYMENT: RequestKind = RequestKind::Deployment;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "remote-ledger-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let builder = fs::DirBuilder::new();
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = builder;
                builder.mode(0o700);
                builder
            };
            match builder.create(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create temporary fixture: {error}"),
            }
        }
    }

    fn ledger(&self) -> PathBuf {
        self.0.join("ledger.sqlite")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture_binding(id: u8, kind: RequestKind) -> RequestBinding {
    let owner = fixture_owner(id, 1, "test-node-a", KEY, kind);
    if kind == DEPLOYMENT {
        RequestBinding::deployment(
            owner,
            "synthetic_app",
            "0123456789abcdef0123456789abcdef01234567".parse().unwrap(),
        )
        .unwrap()
    } else {
        RequestBinding::execution(
            owner,
            &ShellCommand::new(PLAINTEXT.into()).unwrap(),
            fixture_profile(kind),
        )
        .unwrap()
    }
}

fn fixture_profile(kind: RequestKind) -> Option<ProfileBinding> {
    (kind == PROFILED).then_some(ProfileBinding::new(
        ExecutionProfile::Standard,
        ProfileWireVersion::RuntimeOnly,
    ))
}

fn fixture_owner(id: u8, principal: u8, node: &str, key: &str, kind: RequestKind) -> RequestOwner {
    RequestOwner::from_trusted_ledger(
        format!("{id:032x}").parse().unwrap(),
        format!("{principal:024x}").parse().unwrap(),
        node.parse().unwrap(),
        key.parse().unwrap(),
        kind,
    )
}

fn binding(
    id: u8,
    principal: u8,
    node: &str,
    key: &str,
    kind: RequestKind,
    digest: &str,
) -> RequestBinding {
    RequestBinding::from_trusted_digest(
        fixture_owner(id, principal, node, key, kind),
        digest.parse().unwrap(),
        fixture_profile(kind),
    )
    .unwrap()
}

fn id(binding: &RequestBinding) -> RequestId {
    binding.owner().request_id()
}

fn reserve(ledger: &mut Ledger, binding: &RequestBinding) -> RequestSnapshot {
    match ledger.reserve(binding, 100, 200).unwrap() {
        ReserveOutcome::Inserted(snapshot) => snapshot,
        other => panic!("expected a fresh reservation, got {other:?}"),
    }
}

fn claim(ledger: &mut Ledger, binding: &RequestBinding, now: i64) -> DispatchClaim {
    match ledger.claim(binding, now).unwrap() {
        ClaimOutcome::Claimed(claim) => claim,
        other => panic!("expected one dispatch claim, got {other:?}"),
    }
}

fn expect_prior(
    ledger: &mut Ledger,
    binding: &RequestBinding,
    now: i64,
    expected: &RequestSnapshot,
) {
    match ledger.claim(binding, now).unwrap() {
        ClaimOutcome::Prior(snapshot) => assert_eq!(&snapshot, expected),
        ClaimOutcome::Claimed(_) => panic!("a request already decided became dispatchable"),
    }
}

fn probe(path: &Path) -> Connection {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

#[test]
fn create_reopen_and_duplicate_create_keep_identity_and_contents() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    assert!(Ledger::open_existing(&path).is_err());
    assert!(!path.exists());
    let mut ledger = Ledger::create_new(&path).unwrap();
    let binding = fixture_binding(1, ORDINARY);
    let expected = reserve(&mut ledger, &binding);
    drop(ledger);
    let bytes = fs::read(&path).unwrap();
    assert!(matches!(
        Ledger::create_new(&path),
        Err(LedgerError::AlreadyExists)
    ));
    assert_eq!(fs::read(&path).unwrap(), bytes);

    let reopened = Ledger::open_existing(&path).unwrap();
    assert_eq!(reopened.get(id(&binding)).unwrap(), Some(expected));
    let second = scratch.0.join("second.sqlite");
    drop(Ledger::create_new(&second).unwrap());
    let identity = |path: &Path| -> RequestId {
        probe(path)
            .query_row("SELECT id FROM ledger_identity", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap()
            .parse()
            .unwrap()
    };
    assert_ne!(identity(&path), identity(&second));
}

// Restore the exact DDL so tests isolate malformed data from schema tampering.
fn corrupt_fixture(db: &Connection, trigger: &str, sql: &str) {
    let ddl: String = db
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name=?1",
            [trigger],
            |row| row.get(0),
        )
        .unwrap();
    db.execute_batch(&format!("DROP TRIGGER {trigger}; {sql}; {ddl};"))
        .unwrap();
}

#[test]
fn rejects_foreign_version_and_identity_without_overwriting_data() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    drop(Ledger::create_new(&path).unwrap());
    let original = fs::read(&path).unwrap();
    for sql in [
        "PRAGMA application_id=0",
        "PRAGMA user_version=99",
        "DELETE FROM ledger_identity",
        "UPDATE ledger_identity SET id='SYNTHETIC_LEDGER_PLAINTEXT_8fbc2a'",
    ] {
        fs::write(&path, &original).unwrap();
        let db = Connection::open(&path).unwrap();
        match sql {
            sql if sql.starts_with("DELETE") => {
                corrupt_fixture(&db, "ledger_identity_no_delete", sql)
            }
            sql if sql.starts_with("UPDATE") => {
                corrupt_fixture(&db, "ledger_identity_no_update", sql)
            }
            sql => db.execute_batch(sql).unwrap(),
        }
        drop(db);
        let bytes = fs::read(&path).unwrap();
        let error = Ledger::open_existing(&path).err().unwrap();
        assert_eq!(error, LedgerError::InvalidSchema);
        assert!(!error.to_string().contains(PLAINTEXT));
        assert!(!format!("{error:?}").contains(PLAINTEXT));
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    fs::write(&path, PLAINTEXT).unwrap();
    let error = Ledger::open_existing(&path).err().unwrap();
    assert!(!error.to_string().contains(PLAINTEXT));
    assert!(!format!("{error:?}").contains(PLAINTEXT));
    assert!(matches!(
        Ledger::create_new(&path),
        Err(LedgerError::AlreadyExists)
    ));
    assert_eq!(fs::read(&path).unwrap(), PLAINTEXT.as_bytes());
}

#[test]
fn every_independent_binding_mismatch_preserves_the_original_reservation() {
    let scratch = Scratch::new();
    let mut ledger = Ledger::create_new(&scratch.ledger()).unwrap();
    let original = fixture_binding(1, ORDINARY);
    let original_snapshot = reserve(&mut ledger, &original);
    let other_hex = "55".repeat(32);
    let digest = original.payload_digest().to_string();
    let variants = [
        binding(1, 2, "test-node-a", KEY, ORDINARY, &digest),
        binding(1, 1, "test-node-b", KEY, ORDINARY, &digest),
        binding(1, 1, "test-node-a", &other_hex, ORDINARY, &digest),
        binding(1, 1, "test-node-a", KEY, PROFILED, &digest),
        binding(1, 1, "test-node-a", KEY, DEPLOYMENT, &digest),
        binding(1, 1, "test-node-a", KEY, ORDINARY, &other_hex),
    ];
    for changed in variants {
        assert_eq!(
            ledger.reserve(&changed, 120, 400),
            Err(LedgerError::BindingMismatch)
        );
        assert!(matches!(
            ledger.claim(&changed, 120),
            Err(LedgerError::BindingMismatch)
        ));
    }
    assert_eq!(
        ledger.reserve(&original, 250, 500).unwrap(),
        ReserveOutcome::Prior(original_snapshot.clone())
    );
    assert_eq!(ledger.get(id(&original)).unwrap(), Some(original_snapshot));
}

#[test]
fn two_connections_racing_for_same_request_insert_once_and_claim_once() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    drop(Ledger::create_new(&path).unwrap());
    let barrier = Arc::new(Barrier::new(2));
    let entries: Vec<_> = (0..2)
        .map(|index| {
            let mut ledger = Ledger::open_existing(&path).unwrap();
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                let binding = fixture_binding(1, ORDINARY);
                barrier.wait();
                let reservation = ledger.reserve(&binding, 100 + index, 200 + index);
                barrier.wait();
                let status = ledger.claim(&binding, 150);
                (reservation.unwrap(), status.unwrap())
            })
        })
        .collect();
    let results: Vec<_> = entries
        .into_iter()
        .map(|entry| entry.join().unwrap())
        .collect();
    let inserted: Vec<_> = results
        .iter()
        .filter_map(|(reservation, _)| {
            if let ReserveOutcome::Inserted(snapshot) = reservation {
                Some(snapshot)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(inserted.len(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|(_, status)| matches!(status, ClaimOutcome::Claimed(_)))
            .count(),
        1
    );
    for (reserve, claim) in &results {
        if let ReserveOutcome::Prior(prior) = reserve {
            assert_eq!(prior, inserted[0]);
        }
        if let ClaimOutcome::Prior(prior) = claim {
            assert_eq!(prior.state(), LedgerState::Dispatching);
            assert_eq!(prior.expires_at(), inserted[0].expires_at());
            assert_eq!(prior.updated_at(), 150);
        }
    }
}

#[test]
fn losing_the_in_memory_claim_leaves_a_durable_non_replayable_state() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let binding = fixture_binding(1, ORDINARY);
    {
        let mut ledger = Ledger::create_new(&path).unwrap();
        reserve(&mut ledger, &binding);
        assert_eq!(claim(&mut ledger, &binding, 130).binding(), &binding);
    }

    let mut reopened = Ledger::open_existing(&path).unwrap();
    let expected = reopened.get(id(&binding)).unwrap().unwrap();
    assert_eq!(expected.state(), LedgerState::Dispatching);
    assert_eq!(expected.updated_at(), 130);
    expect_prior(&mut reopened, &binding, 300, &expected);
    assert_eq!(
        reopened.reserve(&binding, 300, 500).unwrap(),
        ReserveOutcome::Prior(expected)
    );
}

#[test]
fn expiry_is_inclusive_before_claim_and_does_not_reclassify_a_prior_claim() {
    let scratch = Scratch::new();
    let mut ledger = Ledger::create_new(&scratch.ledger()).unwrap();
    let before = fixture_binding(1, ORDINARY);
    let boundary = fixture_binding(2, ORDINARY);
    let after = fixture_binding(3, PROFILED);
    assert_eq!(
        ledger.reserve(&before, 100, 100),
        Err(LedgerError::InvalidDeadline)
    );
    assert!(matches!(
        ledger.claim(&before, 100),
        Err(LedgerError::UnknownRequest)
    ));
    for binding in [&before, &boundary, &after] {
        reserve(&mut ledger, binding);
    }
    assert!(matches!(
        ledger.claim(&before, 99),
        Err(LedgerError::InvalidDeadline)
    ));
    let _claim = claim(&mut ledger, &before, 199);
    let dispatching = ledger.get(id(&before)).unwrap().unwrap();
    expect_prior(&mut ledger, &before, 200, &dispatching);
    for (binding, now) in [(&boundary, 200), (&after, 201)] {
        let ClaimOutcome::Prior(expired) = ledger.claim(binding, now).unwrap() else {
            panic!("an expired request acquired a dispatch claim");
        };
        assert_eq!(expired.state(), LedgerState::ExpiredBeforeDispatch);
        assert_eq!(expired.updated_at(), now);
        assert_eq!(expired.expires_at(), 200);
        expect_prior(&mut ledger, binding, 199, &expired);
    }
}

#[test]
fn dispatch_evidence_preserves_confirmation_uncertainty_and_typed_rejection() {
    let scratch = Scratch::new();
    let mut ledger = Ledger::create_new(&scratch.ledger()).unwrap();
    let capacity = StartRejection::CapacityExhausted;
    let admission = StartRejection::CapacityOrAdmission;
    let cases = [
        (
            ORDINARY,
            DispatchEvidence::Confirmed,
            Some(LedgerState::Dispatched),
        ),
        (
            DEPLOYMENT,
            DispatchEvidence::Uncertain,
            Some(LedgerState::Uncertain),
        ),
        (
            ORDINARY,
            DispatchEvidence::Rejected(capacity),
            Some(LedgerState::Rejected(capacity)),
        ),
        (
            PROFILED,
            DispatchEvidence::Rejected(admission),
            Some(LedgerState::Rejected(admission)),
        ),
        (ORDINARY, DispatchEvidence::Rejected(admission), None),
        (PROFILED, DispatchEvidence::Rejected(capacity), None),
        (DEPLOYMENT, DispatchEvidence::Rejected(capacity), None),
    ];
    for (index, (kind, evidence, state)) in (1..).zip(cases) {
        let binding = fixture_binding(index, kind);
        reserve(&mut ledger, &binding);
        let claim = claim(&mut ledger, &binding, 130);
        let result = ledger.record_dispatch(claim, evidence, 125);
        let observed = ledger.get(id(&binding)).unwrap().unwrap();
        if let Some(state) = state {
            assert_eq!(result.unwrap(), observed);
            assert_eq!(observed.state(), state);
        } else {
            assert_eq!(result, Err(LedgerError::InvalidTransition));
            assert_eq!(observed.state(), LedgerState::Dispatching);
        }
        assert_eq!(observed.updated_at(), 130);
        expect_prior(&mut ledger, &binding, 140, &observed);
    }
}

#[test]
fn dispatch_claim_is_bound_to_the_persisted_ledger_instance() {
    let scratch = Scratch::new();
    let binding = fixture_binding(1, ORDINARY);
    let path = scratch.ledger();
    let mut source = Ledger::create_new(&path).unwrap();
    let mut other = Ledger::create_new(&scratch.0.join("other.sqlite")).unwrap();
    reserve(&mut source, &binding);
    reserve(&mut other, &binding);
    let source_claim = claim(&mut source, &binding, 130);
    let other_claim = claim(&mut other, &binding, 130);
    assert_eq!(
        other.record_dispatch(source_claim, DispatchEvidence::Confirmed, 140),
        Err(LedgerError::WrongLedger)
    );
    assert_eq!(
        other.get(id(&binding)).unwrap().unwrap().state(),
        LedgerState::Dispatching
    );
    assert_eq!(
        source.get(id(&binding)).unwrap().unwrap().state(),
        LedgerState::Dispatching
    );
    drop(source);
    assert_eq!(
        other
            .record_dispatch(other_claim, DispatchEvidence::Confirmed, 140)
            .unwrap()
            .state(),
        LedgerState::Dispatched
    );

    let mut reopened = Ledger::open_existing(&path).unwrap();
    let second = fixture_binding(2, DEPLOYMENT);
    reserve(&mut reopened, &second);
    let receipt = claim(&mut reopened, &second, 130);
    drop(reopened);
    assert_eq!(
        Ledger::open_existing(&path)
            .unwrap()
            .record_dispatch(receipt, DispatchEvidence::Confirmed, 140)
            .unwrap()
            .state(),
        LedgerState::Dispatched
    );
}

#[test]
fn ledger_persists_the_digest_and_private_payload_and_lookup_never_changes_the_file() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let binding = fixture_binding(1, ORDINARY);
    let mut ledger = Ledger::create_new(&path).unwrap();
    let expected = reserve(&mut ledger, &binding);
    drop(ledger);
    let original = fs::read(&path).unwrap();
    let read_back = Ledger::open_existing(&path).unwrap();
    let observer = probe(&path);
    let version = |db: &Connection| {
        db.pragma_query_value(None, "data_version", |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let before = version(&observer);
    assert_eq!(read_back.get(id(&binding)).unwrap(), Some(expected));
    assert_eq!(
        read_back.get(id(&fixture_binding(2, ORDINARY))).unwrap(),
        None
    );
    assert_eq!(version(&observer), before);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 1);
    let digest: String = observer
        .query_row("SELECT payload_digest FROM requests", [], |row| row.get(0))
        .unwrap();
    assert_eq!(digest, binding.payload_digest().to_string());
    let private: String = observer
        .query_row("SELECT payload FROM request_payloads", [], |row| row.get(0))
        .unwrap();
    assert_eq!(private, PLAINTEXT);
    for view in ["request_current", "request_history"] {
        let mut stmt = observer.prepare(&format!("SELECT * FROM {view}")).unwrap();
        assert!(!stmt.column_names().any(|column| column == "payload"));
        let mut rows = stmt.query([]).unwrap();
        let row = rows.next().unwrap().unwrap();
        for index in 0..row.as_ref().column_count() {
            if let Ok(rusqlite::types::ValueRef::Text(value)) = row.get_ref(index) {
                assert_ne!(value, PLAINTEXT.as_bytes());
            }
        }
    }
}

#[test]
fn malformed_persisted_binding_fails_closed_without_exposing_row_contents() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let binding = fixture_binding(1, ORDINARY);
    let mut ledger = Ledger::create_new(&path).unwrap();
    reserve(&mut ledger, &binding);
    drop(ledger);
    let db = Connection::open(&path).unwrap();
    corrupt_fixture(
        &db,
        "requests_no_update",
        &format!(
            "UPDATE requests SET payload_digest='{PLAINTEXT}' WHERE request_id='{}'",
            id(&binding)
        ),
    );
    drop(db);

    let mut reopened = Ledger::open_existing(&path).unwrap();
    let bytes = fs::read(&path).unwrap();
    let error = reopened.get(id(&binding)).unwrap_err();
    assert_eq!(error, LedgerError::InvalidSchema);
    for rendered in [error.to_string(), format!("{error:?}")] {
        assert!(!rendered.contains(PLAINTEXT));
        assert!(!rendered.contains(path.to_str().unwrap()));
    }
    assert_eq!(
        reopened.reserve(&binding, 120, 300),
        Err(LedgerError::InvalidSchema)
    );
    assert!(matches!(
        reopened.claim(&binding, 130),
        Err(LedgerError::InvalidSchema)
    ));
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn separate_request_ids_can_claim_against_the_same_node() {
    let scratch = Scratch::new();
    let mut ledger = Ledger::create_new(&scratch.ledger()).unwrap();
    let first = fixture_binding(1, ORDINARY);
    let second = fixture_binding(2, ORDINARY);
    reserve(&mut ledger, &first);
    let _first = claim(&mut ledger, &first, 120);
    reserve(&mut ledger, &second);
    let _second = claim(&mut ledger, &second, 120);
}

#[test]
fn opening_requires_requests_with_a_primary_key_even_with_valid_markers_and_identity() {
    for leave_nonunique_table in [false, true] {
        let scratch = Scratch::new();
        let path = scratch.ledger();
        let mut ledger = Ledger::create_new(&path).unwrap();
        reserve(&mut ledger, &fixture_binding(1, ORDINARY));
        drop(ledger);

        let db = Connection::open(&path).unwrap();
        let ddl: String = db
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name='requests'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        db.execute_batch("PRAGMA foreign_keys=OFF; DROP TABLE requests;")
            .unwrap();
        if leave_nonunique_table {
            let nonunique = ddl
                .replacen("request_id TEXT PRIMARY KEY", "request_id TEXT", 1)
                .replacen("STRICT, WITHOUT ROWID", "STRICT", 1);
            assert_ne!(nonunique, ddl);
            db.execute_batch(&nonunique).unwrap();
        }
        drop(db);

        let original = fs::read(&path).unwrap();
        assert_eq!(
            Ledger::open_existing(&path).err(),
            Some(LedgerError::InvalidSchema),
            "incompatible schema (nonunique table: {leave_nonunique_table})",
        );
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}

#[test]
fn opening_requires_exactly_one_valid_identity_row() {
    for sql in [
        "UPDATE ledger_identity SET singleton=2;",
        "INSERT INTO ledger_identity (singleton,id) SELECT 2,id FROM ledger_identity;",
    ] {
        let scratch = Scratch::new();
        let path = scratch.ledger();
        drop(Ledger::create_new(&path).unwrap());
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA ignore_check_constraints=ON;")
            .unwrap();
        corrupt_fixture(&db, "ledger_identity_no_update", sql);
        drop(db);

        let original = fs::read(&path).unwrap();
        assert_eq!(
            Ledger::open_existing(&path).err(),
            Some(LedgerError::InvalidSchema),
            "{sql}",
        );
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}

#[test]
fn opening_a_valid_ledger_reads_without_acquiring_a_write_lock_or_modifying_the_file() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let binding = fixture_binding(1, ORDINARY);
    let mut ledger = Ledger::create_new(&path).unwrap();
    let expected = reserve(&mut ledger, &binding);
    drop(ledger);

    let original = fs::read(&path).unwrap();
    let observer = probe(&path);
    let version = |db: &Connection| {
        db.pragma_query_value(None, "data_version", |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let before = version(&observer);
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE;").unwrap();

    let opened = Ledger::open_existing(&path).unwrap();
    assert_eq!(version(&observer), before);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 1);
    assert_eq!(opened.get(id(&binding)).unwrap(), Some(expected));
    writer.execute_batch("ROLLBACK;").unwrap();
}

#[test]
fn python_execution_digests_and_profiles_survive_reopen() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let corpus = include_str!("fixtures/legacy_execution_digests.jsonl");
    let mut ledger = Ledger::create_new(&path).unwrap();
    let mut cases = Vec::new();
    let mut digests = std::collections::HashSet::new();

    for (index, line) in (1..).zip(corpus.lines()) {
        let case: serde_json::Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let version = case["profile_version"].as_u64();
        let profile = version.map(|version| {
            let profile = ProfileBinding::from_wire(
                case["runtime_seconds"].as_u64().unwrap(),
                version,
                case["memory_max_bytes"].as_u64(),
            )
            .unwrap();
            assert_eq!(
                profile.profile().wire_name(),
                case["profile"].as_str().unwrap()
            );
            profile
        });
        let owner = RequestOwner::from_trusted_ledger(
            format!("{index:032x}").parse().unwrap(),
            case["principal"].as_str().unwrap().parse().unwrap(),
            case["node"].as_str().unwrap().parse().unwrap(),
            case["host_key"].as_str().unwrap().parse().unwrap(),
            if profile.is_some() {
                PROFILED
            } else {
                ORDINARY
            },
        );
        let command = ShellCommand::new(case["command"].as_str().unwrap().into()).unwrap();
        let binding = RequestBinding::execution(owner, &command, profile).unwrap();
        let digest = binding.payload_digest().to_string();
        assert_eq!(digest, case["digest"].as_str().unwrap(), "{name}");
        assert!(
            digests.insert(digest),
            "unexpected duplicate digest for {name}"
        );
        assert!(!format!("{binding:?}").contains("fixture-digest-6b329c"));

        let snapshot = reserve(&mut ledger, &binding);
        cases.push((
            binding,
            snapshot,
            profile,
            version,
            case["memory_max_bytes"].as_i64(),
        ));
    }
    drop(ledger);

    let bytes = fs::read(&path).unwrap();
    let mut reopened = Ledger::open_existing(&path).unwrap();
    let observer = probe(&path);
    for (binding, snapshot, profile, version, memory) in cases {
        let read_back = reopened.get(id(&binding)).unwrap().unwrap();
        assert_eq!(read_back.binding(), &binding);
        assert_eq!(read_back.binding().profile(), profile);
        assert_eq!(read_back, snapshot);
        let stored: (Option<i64>, Option<i64>, Option<i64>) = observer
            .query_row(
                "SELECT runtime_seconds,profile_version,memory_max_bytes FROM request_current WHERE request_id=?1",
                [id(&binding).to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            stored,
            (
                profile.map(|p| i64::from(p.runtime_seconds())),
                version.map(|v| v as i64),
                memory
            ),
        );
        assert_eq!(
            reopened.reserve(&binding, 160, 600).unwrap(),
            ReserveOutcome::Prior(snapshot)
        );
    }
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn binding_requires_the_right_family_for_profiles_and_only_execution_accepts_shell_payloads() {
    let command = ShellCommand::new("opaque synthetic input".into()).unwrap();
    let profile = ProfileBinding::new(ExecutionProfile::Standard, ProfileWireVersion::RuntimeOnly);
    for (kind, given) in [
        (PROFILED, None),
        (ORDINARY, Some(profile)),
        (DEPLOYMENT, Some(profile)),
    ] {
        let trusted = fixture_binding(1, kind);
        assert_eq!(
            RequestBinding::from_trusted_digest(
                trusted.owner().clone(),
                trusted.payload_digest(),
                given
            ),
            Err(LedgerError::BindingMismatch),
        );
        assert_eq!(
            RequestBinding::execution(trusted.owner().clone(), &command, given),
            Err(LedgerError::BindingMismatch),
        );
    }
    let deployment = fixture_binding(1, DEPLOYMENT);
    assert_eq!(
        RequestBinding::execution(deployment.owner().clone(), &command, None),
        Err(LedgerError::BindingMismatch),
    );
}

#[test]
fn a_changed_profile_or_budget_conflicts_even_when_trusted_digest_is_unchanged() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let original = fixture_binding(1, PROFILED);
    let mut ledger = Ledger::create_new(&path).unwrap();
    let snapshot = reserve(&mut ledger, &original);
    drop(ledger);

    let mut reopened = Ledger::open_existing(&path).unwrap();
    for profile in [
        ProfileBinding::new(ExecutionProfile::Extended, ProfileWireVersion::RuntimeOnly),
        ProfileBinding::new(
            ExecutionProfile::Standard,
            ProfileWireVersion::RuntimeAndMemory,
        ),
    ] {
        let changed = RequestBinding::from_trusted_digest(
            original.owner().clone(),
            original.payload_digest(),
            Some(profile),
        )
        .unwrap();
        assert_eq!(
            reopened.reserve(&changed, 160, 600),
            Err(LedgerError::BindingMismatch)
        );
        assert!(matches!(
            reopened.claim(&changed, 160),
            Err(LedgerError::BindingMismatch)
        ));
    }
    assert_eq!(reopened.get(id(&original)).unwrap(), Some(snapshot));
}

#[test]
fn malformed_stored_profiles_fail_closed() {
    let cases = [
        (
            PROFILED,
            "requests_no_update",
            "UPDATE requests SET profile_id=NULL",
        ),
        (
            PROFILED,
            "requests_no_update",
            "UPDATE requests SET profile_id='missing-profile'",
        ),
        (
            ORDINARY,
            "requests_no_update",
            "UPDATE requests SET profile_id='standard-v2'",
        ),
        (
            DEPLOYMENT,
            "requests_no_update",
            "UPDATE requests SET profile_id='standard-v3'",
        ),
        (
            PROFILED,
            "profile_definitions_no_update",
            "UPDATE profile_definitions SET wire_version=1 WHERE profile_id='standard-v2'",
        ),
        (
            PROFILED,
            "profile_definitions_no_update",
            "UPDATE profile_definitions SET wire_memory_bytes=134217728 WHERE profile_id='standard-v2'",
        ),
        (
            PROFILED,
            "profile_definitions_no_update",
            "UPDATE profile_definitions SET runtime_seconds=60 WHERE profile_id='standard-v2'",
        ),
    ];
    for (kind, trigger, sql) in cases {
        let scratch = Scratch::new();
        let path = scratch.ledger();
        let mut ledger = Ledger::create_new(&path).unwrap();
        reserve(&mut ledger, &fixture_binding(1, kind));
        drop(ledger);

        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA foreign_keys=OFF; PRAGMA ignore_check_constraints=ON;")
            .unwrap();
        corrupt_fixture(&db, trigger, sql);
        drop(db);
        let original = fs::read(&path).unwrap();
        match Ledger::open_existing(&path) {
            Err(error) => assert_eq!(error, LedgerError::InvalidSchema, "{sql}"),
            Ok(reopened) => assert_eq!(
                reopened.get(id(&fixture_binding(1, kind))),
                Err(LedgerError::InvalidSchema),
                "{sql}"
            ),
        }
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}

#[test]
fn version_one_is_not_opened_or_migrated() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    drop(Ledger::create_new(&path).unwrap());
    Connection::open(&path)
        .unwrap()
        .execute_batch("PRAGMA user_version=1;")
        .unwrap();
    let original = fs::read(&path).unwrap();
    assert_eq!(
        Ledger::open_existing(&path).err(),
        Some(LedgerError::InvalidSchema)
    );
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[path = "support/worker_reconciliation.rs"]
mod worker_reconciliation;

#[path = "support/writer_lifecycle.rs"]
mod writer_lifecycle;

#[path = "support/append_only_schema.rs"]
mod append_only_schema;

#[path = "support/private_payload.rs"]
mod private_payload;

#[path = "support/exit_evidence.rs"]
mod exit_evidence;

#[path = "support/execution_context.rs"]
mod execution_context;

#[path = "support/offline.rs"]
mod offline;

#[path = "support/bounded.rs"]
mod bounded;

#[cfg(target_os = "linux")]
#[path = "support/native_linux.rs"]
mod native_linux;

#[path = "support/python_history.rs"]
mod python_history;
