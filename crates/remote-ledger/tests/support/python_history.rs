use super::Scratch;
use remote_ledger::{FrozenPythonHistory, HistoricalPythonOwner, LedgerError};
use remote_protocol::RequestId;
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
    python(&authority, &source, "locked");

    let destination = scratch.ledger();
    let writer = reader
        .create_gateway(&destination, LIMIT, &expected)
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
        reader.create_gateway(&destination, LIMIT, &proposed),
        Err(LedgerError::BindingMismatch)
    ));
    assert!(!destination.exists());

    let mut wrong = (1..=5).map(owner).collect::<Vec<_>>();
    wrong[1].principal = owner(3).principal;
    assert!(matches!(
        reader.create_gateway(&destination, LIMIT, &wrong),
        Err(LedgerError::BindingMismatch)
    ));
    wrong[1] = owner(2);
    wrong[1].node = owner(3).node;
    assert!(matches!(
        reader.create_gateway(&destination, LIMIT, &wrong),
        Err(LedgerError::BindingMismatch)
    ));
    wrong[1] = owner(1);
    assert!(matches!(
        reader.create_gateway(&destination, LIMIT, &wrong),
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
