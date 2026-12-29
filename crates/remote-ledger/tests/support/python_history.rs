use super::Scratch;
use remote_auth::{
    AuthError, CoreAccess, CredentialId, CredentialRecord, CredentialScope, CredentialSnapshot,
    PrincipalId, authorize_core,
};
use remote_ledger::{
    ExecutionBackend, FrozenPythonHistory, HistoricalPythonOwner, LedgerError, PythonHealthKind,
    PythonHealthOwner, WriterSession,
};
use remote_protocol::{GatewayExecArgs, NodeId, RequestId};
use rusqlite::Connection;
use std::{
    fs,
    num::NonZeroU32,
    path::{Path, PathBuf},
    process::Command,
};

const LIMIT: NonZeroU32 = NonZeroU32::new(16).unwrap();
const FENCE: RequestId = RequestId::from_bytes([0xfa; 16]);
const FIXTURE: &str = include_str!("python_history_fixture.py");

fn authority() -> Option<PathBuf> {
    std::env::var_os("GWAY_TEST_PYTHON_AUTHORITY").map(PathBuf::from)
}

fn python(authority: &Path, database: &Path, action: &str) {
    let result = Command::new("python3")
        .args(["-B", "-c", FIXTURE])
        .arg(database)
        .arg(action)
        .env("PYTHONPATH", authority)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "Python fixture {action} failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn owner(number: u8) -> HistoricalPythonOwner {
    HistoricalPythonOwner {
        request_id: RequestId::from_bytes([number; 16]),
        principal: format!("{number:02x}").repeat(12).parse().unwrap(),
        node: format!("gway-{}", 880000 + u32::from(number))
            .parse()
            .unwrap(),
    }
}

const PERIODIC_ID: &str = "00000000002a52114087855ad00bc489";
const FUTURE_ID: &str = "00000000002b84cf37aba83fb89ca0bc";

fn periodic_nodes() -> [NodeId; 2] {
    [
        "gway-880007".parse().unwrap(),
        "gway-880008".parse().unwrap(),
    ]
}

fn health() -> [PythonHealthOwner; 2] {
    [
        PythonHealthOwner {
            request_id: PERIODIC_ID.parse().unwrap(),
            node: "gway-880007".parse().unwrap(),
            kind: PythonHealthKind::Periodic,
        },
        PythonHealthOwner {
            request_id: RequestId::from_bytes([0x12; 16]),
            node: "gway-001".parse().unwrap(),
            kind: PythonHealthKind::Probe("13".repeat(12).parse().unwrap()),
        },
    ]
}

struct SyntheticCredential(CredentialId);
impl CredentialSnapshot for SyntheticCredential {
    fn authenticate_leaf(&self, _: &str) -> Result<CredentialId, AuthError> {
        Ok(self.0)
    }
    fn record(&self, id: CredentialId) -> Result<Option<CredentialRecord>, AuthError> {
        Ok(Some(CredentialRecord {
            id,
            scope: CredentialScope::Execute,
            expires_at: 200,
            revoked: false,
            parent: None,
        }))
    }
    fn operator_binding(&self, _: CredentialId) -> Result<Option<PrincipalId>, AuthError> {
        Ok(None)
    }
}

fn args(id: RequestId, node: &str) -> GatewayExecArgs {
    GatewayExecArgs::decode(
        format!(r#"{{"node":"{node}","request_id":"{id}","command":"exit 0"}}"#).as_bytes(),
    )
    .unwrap()
}

#[test]
fn exact_frozen_history_keeps_pending_and_uncertain_owners_without_payloads() {
    let Some(authority) = authority() else { return };
    let scratch = Scratch::new();
    let source = scratch.0.join("python.sqlite3");
    python(&authority, &source, "prepare");
    python(&authority, &source, "freeze");
    let before = fs::read(&source).unwrap();
    let reader = FrozenPythonHistory::open(&source, FENCE, LIMIT).unwrap();
    let mut expected = (1..=4).map(owner).collect::<Vec<_>>();
    assert!(reader.owners() == expected);
    expected.reverse();
    assert_eq!(reader.health_owners(), &health());
    python(&authority, &source, "locked");
    python(&authority, &source, "health_locked");

    let destination = scratch.ledger();
    let writer = reader
        .create_gateway(&destination, LIMIT, &expected, &health(), &periodic_nodes())
        .unwrap();
    for expected in &expected {
        assert!(writer.get(expected.request_id).unwrap().is_none());
    }
    drop(writer);
    assert_eq!(fs::read(&source).unwrap(), before);
    let bytes = fs::read(&destination).unwrap();
    let marker = b"CUTOVER_SYNTHETIC_COMMAND";
    assert!(!bytes.windows(marker.len()).any(|item| item == marker));

    drop(reader);
    // The reader releases only its SQLite transaction. The original fence
    // survives and still rejects both a reservation and a pending dispatch.
    python(&authority, &source, "fenced");
    python(&authority, &source, "claim_fenced");
    python(&authority, &source, "health_fenced");
    // The original purpose-specific authorities can still resolve the old
    // requests in a new Python process while all new admissions stay fenced.
    python(&authority, &source, "reconcile_health");

    let mut writer = WriterSession::open_gateway(&destination, LIMIT).unwrap();
    let credential = SyntheticCredential("21".repeat(12).parse().unwrap());
    let caller = authorize_core(&credential, "synthetic", CoreAccess::Execute, 100).unwrap();
    for prior in health() {
        assert_eq!(
            writer.python_health_owner(prior.request_id).unwrap(),
            Some(prior.clone())
        );
        assert!(!writer.claim_python_health(&prior).unwrap());
        assert_eq!(
            writer.assign_gateway_backend(
                &args(prior.request_id, "gway-880005"),
                caller,
                ExecutionBackend::Python
            ),
            Err(LedgerError::BindingMismatch)
        );
    }
    let mut future = health()[0].clone();
    future.request_id = FUTURE_ID.parse().unwrap();
    assert_eq!(
        writer.assign_gateway_backend(
            &args(future.request_id, future.node.as_str()),
            caller,
            ExecutionBackend::Rust
        ),
        Err(LedgerError::BindingMismatch)
    );
    let at_other_node = args(future.request_id, "gway-880008");
    for backend in [ExecutionBackend::Python, ExecutionBackend::Rust] {
        assert_eq!(
            writer.assign_gateway_backend(&at_other_node, caller, backend),
            Err(LedgerError::BindingMismatch)
        );
    }
    let probe_collision = PythonHealthOwner {
        request_id: future.request_id,
        node: "gway-001".parse().unwrap(),
        kind: PythonHealthKind::Probe(caller.id()),
    };
    assert_eq!(
        writer.claim_python_health(&probe_collision),
        Err(LedgerError::BindingMismatch)
    );
    assert_eq!(writer.python_health_owner(future.request_id).unwrap(), None);
    drop(writer);
    let mut writer = WriterSession::open_gateway(&destination, LIMIT).unwrap();
    assert_eq!(
        writer.assign_gateway_backend(&at_other_node, caller, ExecutionBackend::Python),
        Err(LedgerError::BindingMismatch)
    );
    assert!(writer.claim_python_health(&future).unwrap());
    drop(writer);
    let mut writer = WriterSession::open_gateway(&destination, LIMIT).unwrap();
    assert!(!writer.claim_python_health(&future).unwrap());
}

#[test]
fn omitted_or_disagreeing_history_does_not_create_a_destination() {
    let Some(authority) = authority() else { return };
    let scratch = Scratch::new();
    let source = scratch.0.join("python.sqlite3");
    python(&authority, &source, "prepare");
    let proposed = (1..=4).map(owner).collect::<Vec<_>>();
    // Another assignment lands between the proposed census and the fence.
    python(&authority, &source, "reserve");
    python(&authority, &source, "freeze");
    let reader = FrozenPythonHistory::open(&source, FENCE, LIMIT).unwrap();
    assert_eq!(reader.owners().len(), 5);
    let destination = scratch.ledger();
    assert!(matches!(
        reader.create_gateway(&destination, LIMIT, &proposed, &health(), &periodic_nodes()),
        Err(LedgerError::BindingMismatch)
    ));
    assert!(!destination.exists());

    let complete = (1..=5).map(owner).collect::<Vec<_>>();
    assert!(matches!(
        reader.create_gateway(
            &destination,
            LIMIT,
            &complete,
            &health()[..1],
            &periodic_nodes()
        ),
        Err(LedgerError::BindingMismatch)
    ));
    assert!(!destination.exists());

    let mut wrong = (1..=5).map(owner).collect::<Vec<_>>();
    wrong[1].principal = owner(3).principal;
    assert!(matches!(
        reader.create_gateway(&destination, LIMIT, &wrong, &health(), &periodic_nodes()),
        Err(LedgerError::BindingMismatch)
    ));
    wrong[1] = owner(2);
    wrong[1].node = owner(3).node;
    assert!(matches!(
        reader.create_gateway(&destination, LIMIT, &wrong, &health(), &periodic_nodes()),
        Err(LedgerError::BindingMismatch)
    ));
    wrong[1] = owner(1);
    assert!(matches!(
        reader.create_gateway(&destination, LIMIT, &wrong, &health(), &periodic_nodes()),
        Err(LedgerError::BindingMismatch)
    ));
    assert!(!destination.exists());
}

#[test]
fn python_history_refuses_missing_fence_or_a_concurrent_writer() {
    let Some(authority) = authority() else { return };
    let scratch = Scratch::new();
    let source = scratch.0.join("python.sqlite3");
    python(&authority, &source, "prepare");
    assert!(matches!(
        FrozenPythonHistory::open(&source, FENCE, LIMIT),
        Err(LedgerError::BindingMismatch)
    ));
    python(&authority, &source, "freeze");
    assert!(matches!(
        FrozenPythonHistory::open(&source, RequestId::from_bytes([0xbb; 16]), LIMIT),
        Err(LedgerError::BindingMismatch)
    ));

    let assignment = Connection::open(&source).unwrap();
    assignment.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(matches!(
        FrozenPythonHistory::open(&source, FENCE, LIMIT),
        Err(LedgerError::WriterBusy)
    ));
    assignment.execute_batch("ROLLBACK").unwrap();
    assert!(FrozenPythonHistory::open(&source, FENCE, LIMIT).is_ok());
}

#[test]
fn rejects_baseline_health_fence_gap_and_cross_namespace_collision() {
    let Some(authority) = authority() else { return };
    let scratch = Scratch::new();
    let baseline = scratch.0.join("baseline.sqlite3");
    python(&authority, &baseline, "baseline");
    python(&authority, &baseline, "freeze");
    assert!(matches!(
        FrozenPythonHistory::open(&baseline, FENCE, LIMIT),
        Err(LedgerError::InvalidSchema)
    ));

    let tampered = scratch.0.join("tampered.sqlite3");
    python(&authority, &tampered, "tampered");
    python(&authority, &tampered, "freeze");
    assert!(matches!(
        FrozenPythonHistory::open(&tampered, FENCE, LIMIT),
        Err(LedgerError::InvalidSchema)
    ));

    let conflicting = scratch.0.join("conflict.sqlite3");
    python(&authority, &conflicting, "collision");
    python(&authority, &conflicting, "freeze");
    assert!(matches!(
        FrozenPythonHistory::open(&conflicting, FENCE, LIMIT),
        Err(LedgerError::BindingMismatch)
    ));
}

fn revision_seven_fixture(authority: &Path, database: &Path, action: &str) {
    let fixture = include_str!("python_history_v7_fixture.py");
    let result = Command::new("python3")
        .args(["-B", "-c", fixture])
        .arg(database)
        .arg(action)
        .env("PYTHONPATH", authority)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "Python 7 fixture {action} failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    if action == "scale" {
        print!("{}", String::from_utf8_lossy(&result.stdout));
    }
}

fn revision_seven_nodes() -> [NodeId; 3] {
    ["gway-001", "gway-880007", "gway-880008"].map(|node| node.parse().unwrap())
}

fn revision_seven_health() -> [PythonHealthOwner; 3] {
    let periodic = |rid: &str| PythonHealthOwner {
        request_id: rid.parse().unwrap(),
        node: "gway-880007".parse().unwrap(),
        kind: PythonHealthKind::Periodic,
    };
    [
        periodic("0000000007e1816c2d806e44d1ca2223"),
        periodic("000000000fc23a0a1cbf07a3946bb105"),
        health()[1].clone(),
    ]
}

fn revision_seven_owner() -> [HistoricalPythonOwner; 1] {
    [HistoricalPythonOwner {
        node: "gway-880008".parse().unwrap(),
        ..owner(1)
    }]
}

#[test]
fn revision_seven_carries_retired_ids_across_restart() {
    let Some(authority) = std::env::var_os("GWAY_TEST_PYTHON_V7").map(PathBuf::from) else {
        return;
    };
    let scratch = Scratch::new();
    let source = scratch.0.join("python-v7.sqlite3");
    revision_seven_fixture(&authority, &source, "prepare");
    let destination = scratch.ledger();
    let reader = FrozenPythonHistory::open(&source, FENCE, LIMIT).unwrap();
    let expected = revision_seven_health();
    let prior = revision_seven_owner();
    assert_eq!(reader.legacy_periodic_retention_boundary(), Some(1));
    assert_eq!(reader.health_owners(), &expected);
    // Omitting a retired ID or a node aborts before creating a destination.
    assert!(matches!(
        reader.create_gateway(
            &destination,
            LIMIT,
            &prior,
            &expected[1..],
            &revision_seven_nodes()
        ),
        Err(LedgerError::BindingMismatch)
    ));
    assert!(matches!(
        reader.create_gateway(
            &destination,
            LIMIT,
            &prior,
            &expected,
            &revision_seven_nodes()[..1]
        ),
        Err(LedgerError::BindingMismatch)
    ));
    assert!(!destination.exists());
    drop(reader);
    revision_seven_fixture(&authority, &source, "reconcile");

    let reader = FrozenPythonHistory::open(&source, FENCE, LIMIT).unwrap();
    let writer = reader
        .create_gateway(
            &destination,
            LIMIT,
            &prior,
            &expected,
            &revision_seven_nodes(),
        )
        .unwrap();
    drop(writer);
    drop(reader);

    let mut writer = WriterSession::open_gateway(&destination, LIMIT).unwrap();
    let credential = SyntheticCredential("21".repeat(12).parse().unwrap());
    let caller = authorize_core(&credential, "synthetic", CoreAccess::Execute, 100).unwrap();
    assert!(!writer.claim_python_health(&expected[0]).unwrap());
    assert_eq!(
        writer.python_health_owner(expected[0].request_id).unwrap(),
        Some(expected[0].clone())
    );
    for id in [
        expected[0].request_id,
        // Slot zero may have been purged before registry creation. Its
        // deterministic namespace remains reserved without a fabricated claim.
        "000000000000f3b53fb85b00400a923a".parse().unwrap(),
    ] {
        assert_eq!(
            writer.assign_gateway_backend(&args(id, "gway-880008"), caller, ExecutionBackend::Rust),
            Err(LedgerError::BindingMismatch)
        );
    }
    assert!(
        writer
            .python_health_owner("000000000000f3b53fb85b00400a923a".parse().unwrap())
            .unwrap()
            .is_none()
    );
}

#[test]
fn revision_seven_rejects_missing_or_inconsistent_ownership() {
    let Some(authority) = std::env::var_os("GWAY_TEST_PYTHON_V7").map(PathBuf::from) else {
        return;
    };
    for (trigger, change) in [
        (
            "gateway_request_owner_no_delete",
            "DELETE FROM gateway_request_id_ownership WHERE kind='ordinary'",
        ),
        (
            "gateway_request_owner_no_update",
            "UPDATE gateway_request_id_ownership SET retired=1              WHERE kind='periodic' AND retired=0",
        ),
    ] {
        let scratch = Scratch::new();
        let source = scratch.0.join("python-v7.sqlite3");
        revision_seven_fixture(&authority, &source, "prepare");
        let mut db = Connection::open(&source).unwrap();
        let tx = db.transaction().unwrap();
        let ddl: String = tx
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name=?1",
                [trigger],
                |row| row.get(0),
            )
            .unwrap();
        tx.execute_batch(&format!("DROP TRIGGER {trigger}; {change}; {ddl};"))
            .unwrap();
        tx.execute_batch("UPDATE gway_exec_schema_stamp SET cookie=(SELECT schema_version FROM pragma_schema_version)").unwrap();
        tx.commit().unwrap();
        drop(db);
        assert!(matches!(
            FrozenPythonHistory::open(&source, FENCE, LIMIT),
            Err(LedgerError::BindingMismatch)
        ));
        let db = Connection::open(&source).unwrap();
        assert!(
            db.execute("DELETE FROM request_admission_gate", [])
                .is_err()
        );
        assert!(!scratch.ledger().exists());
    }
}

#[test]
fn revision_seven_releases_one_writer_and_rolls_back_without_reassigning() {
    use remote_ledger::{GatewayOwnership, GatewayRouteClaim, PythonOwnership};

    let Some(authority) = std::env::var_os("GWAY_TEST_PYTHON_V7").map(PathBuf::from) else {
        return;
    };
    let scratch = Scratch::new();
    let other = Scratch::new();
    let source = scratch.0.join("authority.sqlite3");
    revision_seven_fixture(&authority, &source, "prepare");
    let path = scratch.ledger();
    let other_path = other.ledger();
    let reader = FrozenPythonHistory::open(&source, FENCE, LIMIT).unwrap();
    let nodes = revision_seven_nodes();
    let expected = revision_seven_health();
    let history = revision_seven_owner();
    let mut writer = reader
        .create_gateway(&path, LIMIT, &history, &expected, &nodes)
        .unwrap();
    let mut alternate = reader
        .create_gateway(&other_path, LIMIT, &history, &expected, &nodes)
        .unwrap();
    let principal = SyntheticCredential("21".repeat(12).parse().unwrap());
    let caller = authorize_core(&principal, "synthetic", CoreAccess::Execute, 100).unwrap();
    let pilot: NodeId = "gway-880009".parse().unwrap();
    let ordinary = args(RequestId::from_bytes([0x22; 16]), nodes[2].as_str());
    let rust = args(RequestId::from_bytes([0x23; 16]), pilot.as_str());
    let periodic = PythonHealthOwner {
        request_id: "000000000fc3fc8a29a82d6f4c682214".parse().unwrap(),
        ..expected[1].clone()
    };
    let probe = PythonHealthOwner {
        request_id: RequestId::from_bytes([0x24; 16]),
        node: nodes[0].clone(),
        kind: PythonHealthKind::Probe(caller.id()),
    };
    assert_eq!(
        writer.assign_gateway_backend(&ordinary, caller, ExecutionBackend::Python),
        Err(LedgerError::InvalidTransition)
    );
    for owner in [&periodic, &probe] {
        assert_eq!(
            writer.claim_python_health(owner),
            Err(LedgerError::InvalidTransition)
        );
    }
    assert_eq!(
        reader.release_gateway(&mut writer, &nodes[0]),
        Err(LedgerError::BindingMismatch)
    );
    let source_db = Connection::open(&source).unwrap();
    assert_eq!(
        source_db
            .query_row("SELECT count(*) FROM request_cutover_target", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(
        source_db
            .execute("DELETE FROM request_admission_gate", [])
            .is_err()
    );
    // Model an interruption after Python commits the target and before
    // the destination can commit activation. The alternate cannot win.
    source_db
        .execute(
            "INSERT INTO request_cutover_target VALUES(1,?1,?2)",
            [writer.ledger_id().to_string(), pilot.to_string()],
        )
        .unwrap();
    drop(source_db);
    let reader = FrozenPythonHistory::open(&source, FENCE, LIMIT).unwrap();
    assert_eq!(
        reader.release_gateway(&mut alternate, &pilot),
        Err(LedgerError::BindingMismatch)
    );
    assert_eq!(
        alternate.assign_gateway_backend(&ordinary, caller, ExecutionBackend::Python),
        Err(LedgerError::InvalidTransition)
    );
    drop(alternate);
    drop(writer);
    let mut writer = WriterSession::open_gateway(&path, LIMIT).unwrap();
    FrozenPythonHistory::open(&source, FENCE, LIMIT)
        .unwrap()
        .release_gateway(&mut writer, &pilot)
        .unwrap();
    let foreign = args(RequestId::from_bytes([0x25; 16]), "gway-880010");
    assert_eq!(
        writer.assign_gateway_backend(&foreign, caller, ExecutionBackend::Python),
        Err(LedgerError::BindingMismatch)
    );
    let (assigned, ordinary_send) = writer
        .claim_gateway_dispatch(&ordinary, caller, ExecutionBackend::Python)
        .unwrap();
    assert_eq!(assigned, GatewayRouteClaim::New(ExecutionBackend::Python));
    let (assigned, rust_send) = writer
        .claim_gateway_dispatch(&rust, caller, ExecutionBackend::Rust)
        .unwrap();
    assert_eq!(assigned, GatewayRouteClaim::New(ExecutionBackend::Rust));
    let periodic_send = writer
        .claim_python_health_dispatch(&periodic)
        .unwrap()
        .unwrap();
    let probe_send = writer
        .claim_python_health_dispatch(&probe)
        .unwrap()
        .unwrap();
    assert!(writer.get(rust.request_id()).unwrap().is_none());
    writer.begin_gateway_drain().unwrap();
    assert_eq!(
        writer
            .claim_gateway_dispatch(
                &args(RequestId::from_bytes([0x27; 16]), nodes[2].as_str()),
                caller,
                ExecutionBackend::Python
            )
            .err(),
        Some(LedgerError::InvalidTransition)
    );
    drop(rust_send);
    assert_eq!(
        writer.rollback_gateway_to_python(),
        Err(LedgerError::WriterBusy)
    );
    drop(ordinary_send);
    assert_eq!(
        writer.rollback_gateway_to_python(),
        Err(LedgerError::WriterBusy)
    );
    drop(periodic_send);
    assert_eq!(
        writer.rollback_gateway_to_python(),
        Err(LedgerError::WriterBusy)
    );
    drop(writer);
    assert!(matches!(
        WriterSession::open_gateway(&path, LIMIT),
        Err(LedgerError::WriterBusy)
    ));
    drop(probe_send);
    let mut writer = WriterSession::open_gateway(&path, LIMIT).unwrap();
    writer.rollback_gateway_to_python().unwrap();
    assert_eq!(
        writer.assign_gateway_backend(&ordinary, caller, ExecutionBackend::Python),
        Ok(GatewayRouteClaim::Prior(GatewayOwnership::Python(
            PythonOwnership::Assigned
        )))
    );
    assert_eq!(
        writer.gateway_ownership(rust.request_id(), caller, &pilot),
        Ok(Some(GatewayOwnership::Rust))
    );
    for backend in [ExecutionBackend::Python, ExecutionBackend::Rust] {
        assert_eq!(
            writer.assign_gateway_backend(&rust, caller, backend),
            Err(LedgerError::BindingMismatch)
        );
    }
    let fresh_pilot = args(RequestId::from_bytes([0x26; 16]), pilot.as_str());
    for backend in [ExecutionBackend::Python, ExecutionBackend::Rust] {
        assert_eq!(
            writer.assign_gateway_backend(&fresh_pilot, caller, backend),
            Err(LedgerError::BindingMismatch)
        );
    }
    let fresh_python = args(RequestId::from_bytes([0x26; 16]), nodes[2].as_str());
    assert_eq!(
        writer
            .claim_gateway_dispatch(&fresh_python, caller, ExecutionBackend::Python)
            .map(|(claim, _)| claim),
        Ok(GatewayRouteClaim::New(ExecutionBackend::Python))
    );
    for owner in [&periodic, &probe] {
        assert!(!writer.claim_python_health(owner).unwrap());
    }
    assert_eq!(
        FrozenPythonHistory::open(&source, FENCE, LIMIT)
            .unwrap()
            .release_gateway(&mut writer, &pilot),
        Err(LedgerError::InvalidTransition)
    );
    revision_seven_fixture(&authority, &source, "reconcile");
}

#[test]
fn revision_seven_measures_a_bounded_one_node_year() {
    use remote_ledger::WriterByteBudget;
    use std::num::NonZeroU64;

    let Some(authority) = std::env::var_os("GWAY_TEST_PYTHON_V7").map(PathBuf::from) else {
        return;
    };
    let scratch = Scratch::new();
    let source = scratch.0.join("year.sqlite3");
    revision_seven_fixture(&authority, &source, "scale");
    let limit = NonZeroU32::new(110_000).unwrap();
    assert!(matches!(
        FrozenPythonHistory::open(&source, FENCE, LIMIT),
        Err(LedgerError::Capacity)
    ));
    let reader = FrozenPythonHistory::open(&source, FENCE, limit).unwrap();
    assert_eq!(reader.health_owners().len(), 105_120);
    let budget = WriterByteBudget {
        admission_bytes: 16 * 1024 * 1024,
        database_bytes: 32 * 1024 * 1024,
        spare_bytes: NonZeroU64::new(32 * 1024 * 1024).unwrap(),
    };
    let destination = scratch.ledger();
    let writer = reader
        .create_bounded_gateway(
            &destination,
            limit,
            budget,
            &[],
            reader.health_owners(),
            &revision_seven_nodes(),
        )
        .unwrap();
    drop(writer);
    let bytes = fs::metadata(&destination).unwrap().len();
    assert!(bytes < budget.admission_bytes);
    let db = Connection::open(&destination).unwrap();
    let pages: String = db.query_row(
        "SELECT group_concat(name||'='||bytes) FROM (SELECT name,sum(pgsize) bytes FROM dbstat GROUP BY name HAVING name LIKE 'gateway%')",
        [],
        |row| row.get(0),
    ).unwrap();
    println!(
        "cutover_destination records=105120 main_bytes={bytes} pages={pages} budget={budget:?}"
    );
    drop(db);
    drop(reader);
    let writer = WriterSession::open_bounded_gateway(&destination, limit, budget).unwrap();
    assert!(
        writer
            .python_health_owner("000000000000f3b53fb85b00400a923a".parse().unwrap())
            .unwrap()
            .is_some()
    );
}

#[test]
fn revision_seven_first_release_rejects_other_history_before_binding_target() {
    let Some(authority) = std::env::var_os("GWAY_TEST_PYTHON_V7").map(PathBuf::from) else {
        return;
    };
    let scratch = Scratch::new();
    let source = scratch.0.join("source.sqlite3");
    let other = scratch.0.join("other.sqlite3");
    revision_seven_fixture(&authority, &source, "prepare");
    revision_seven_fixture(&authority, &other, "prepare_alternate");
    let wrong = FrozenPythonHistory::open(&other, FENCE, LIMIT).unwrap();
    let mut writer = wrong
        .create_gateway(
            &scratch.ledger(),
            LIMIT,
            wrong.owners(),
            wrong.health_owners(),
            &revision_seven_nodes(),
        )
        .unwrap();
    drop(wrong);
    let reader = FrozenPythonHistory::open(&source, FENCE, LIMIT).unwrap();
    let pilot = "gway-880009".parse().unwrap();
    assert_eq!(
        reader.release_gateway(&mut writer, &pilot),
        Err(LedgerError::BindingMismatch)
    );
    let db = Connection::open(&source).unwrap();
    let count: u32 = db
        .query_row("SELECT count(*) FROM request_cutover_target", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
    assert!(
        db.execute("DELETE FROM request_admission_gate", [])
            .is_err()
    );
}
