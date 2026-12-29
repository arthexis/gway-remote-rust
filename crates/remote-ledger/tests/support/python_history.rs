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
