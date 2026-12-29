use super::{
    ORDINARY, Scratch, claim, corrupt_fixture, fixture_binding, id, probe, reserve,
    worker_reconciliation::{active, cancel, ordinary_peer, reply, result},
};
use remote_ledger::{DispatchEvidence, Ledger, LedgerError, LedgerState, WorkerEvidence};
use remote_protocol::{NodeReply, RequestId, TerminalState};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;

const NODE: &str = "test-node-a";

fn terminal(rid: RequestId, status: &str, code: Option<i32>) -> NodeReply {
    let mut fields = result(status);
    fields["exit_code"] = json!(code);
    reply(NODE, rid, "result", None, fields)
}

fn expired(rid: RequestId, status: &str) -> NodeReply {
    let mut fields = result(status);
    fields["exit_code"] = Value::Null;
    fields["truncated"] = json!(true);
    fields["result_available"] = json!(false);
    fields["reason"] = json!("result_expired");
    reply(NODE, rid, "result", None, fields)
}

#[test]
fn correlated_exit_codes_are_preserved_in_current_and_history_without_replay_writes() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut ledger = Ledger::create_new(&path).unwrap();
    let call = ordinary_peer();
    for (index, (status, value, state)) in (1..).zip([
        ("succeeded", 0, TerminalState::Succeeded),
        ("failed", 38, TerminalState::Failed),
        ("failed", -9, TerminalState::Failed),
        ("cancelled", -15, TerminalState::Cancelled),
        ("timed_out", -9, TerminalState::TimedOut),
    ]) {
        let binding = fixture_binding(index, ORDINARY);
        let rid = id(&binding);
        assert_eq!(reserve(&mut ledger, &binding).legacy_exit_code(), None);
        let proof = claim(&mut ledger, &binding, 110);
        assert_eq!(
            ledger
                .reconcile_worker(&call, rid, &active(rid, "running", false), 120)
                .unwrap()
                .legacy_exit_code(),
            None
        );
        let receipt = terminal(rid, status, Some(value));
        let proof_of_exit = ledger.reconcile_worker(&call, rid, &receipt, 130).unwrap();
        assert_eq!(proof_of_exit.legacy_exit_code(), Some(value));
        assert_eq!(proof_of_exit.state(), LedgerState::Terminal(state));
        let expiry = expired(rid, status);
        let tombstone = ledger.reconcile_worker(&call, rid, &expiry, 140).unwrap();
        assert_eq!(tombstone.legacy_exit_code(), Some(value));
        assert_eq!(tombstone.worker_evidence(), WorkerEvidence::TerminalExpired);
        let original = fs::read(&path).unwrap();
        for redundant in [
            receipt,
            expiry,
            cancel(rid, status),
            cancel(rid, "cancel_requested"),
        ] {
            assert_eq!(
                ledger
                    .reconcile_worker(&call, rid, &redundant, 150)
                    .unwrap(),
                tombstone
            );
        }
        if status != "succeeded" {
            assert_eq!(
                ledger
                    .reconcile_worker(&call, rid, &terminal(rid, status, None), 150)
                    .unwrap(),
                tombstone
            );
            assert_eq!(
                ledger.reconcile_worker(&call, rid, &terminal(rid, status, Some(value + 1)), 150),
                Err(LedgerError::InvalidTransition)
            );
        }
        assert_eq!(
            ledger
                .record_dispatch(proof, DispatchEvidence::Uncertain, 150)
                .unwrap(),
            tombstone
        );
        let db = probe(&path);
        let current: (Option<i32>, i64) = db
            .query_row(
                "SELECT legacy_exit_code,updated_at FROM request_current WHERE request_id=?1",
                [rid.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(current, (Some(value), 140));
        let mut statement = db.prepare(
            "SELECT legacy_exit_code FROM request_history WHERE request_id=?1 ORDER BY event_no"
        ).unwrap();
        let codes = statement
            .query_map([rid.to_string()], |row| row.get::<_, Option<i32>>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(codes, [None, None, None, Some(value), Some(value)]);
        assert_eq!(fs::read(&path).unwrap(), original);
    }
    drop(ledger);
    let reopened = Ledger::open_existing(&path).unwrap();
    assert_eq!(
        reopened
            .get(id(&fixture_binding(3, ORDINARY)))
            .unwrap()
            .unwrap()
            .legacy_exit_code(),
        Some(-9)
    );
}

#[test]
fn status_only_expiry_and_missing_exit_values_do_not_fabricate_a_code() {
    let scratch = Scratch::new();
    let mut ledger = Ledger::create_new(&scratch.ledger()).unwrap();
    let call = ordinary_peer();
    let binding = fixture_binding(1, ORDINARY);
    let rid = id(&binding);
    reserve(&mut ledger, &binding);
    let _proof = claim(&mut ledger, &binding, 110);
    for receipt in [
        cancel(rid, "cancel_requested"),
        cancel(rid, "timed_out"),
        terminal(rid, "timed_out", None),
        expired(rid, "timed_out"),
    ] {
        let snapshot = ledger.reconcile_worker(&call, rid, &receipt, 120).unwrap();
        assert_eq!(snapshot.legacy_exit_code(), None);
    }
    let late = ledger
        .reconcile_worker(&call, rid, &terminal(rid, "timed_out", Some(-9)), 130)
        .unwrap();
    assert_eq!(late.state(), LedgerState::Terminal(TerminalState::TimedOut));
    assert_eq!(late.worker_evidence(), WorkerEvidence::TerminalExpired);
    assert_eq!(late.legacy_exit_code(), Some(-9));
}

#[test]
fn sql_and_opening_reject_corrupt_exit_evidence() {
    for assignment in [
        "legacy_exit_code=2147483648",
        "legacy_exit_code=-2147483649",
        "legacy_exit_code=NULL",
        "legacy_exit_code=1",
        "origin='dispatch'",
    ] {
        let scratch = Scratch::new();
        let path = scratch.ledger();
        let mut ledger = Ledger::create_new(&path).unwrap();
        let binding = fixture_binding(1, ORDINARY);
        let rid = id(&binding);
        reserve(&mut ledger, &binding);
        let _proof = claim(&mut ledger, &binding, 110);
        let db = Connection::open(&path).unwrap();
        for (origin, code) in [
            ("worker", "1"),
            ("worker", "2147483648"),
            ("worker", "NULL"),
            ("dispatch", "0"),
        ] {
            let result = db.execute(&format!(
                "INSERT INTO request_events (request_id,event_no,state,worker_evidence,cancel_requested,observed_at,origin,legacy_exit_code)
                 VALUES (?1,3,'succeeded','terminal_result',0,120,'{origin}',{code})"
            ), [rid.to_string()]);
            assert!(result.is_err(), "{origin} / {code}");
        }
        ledger
            .reconcile_worker(
                &ordinary_peer(),
                rid,
                &terminal(rid, "succeeded", Some(0)),
                120,
            )
            .unwrap();
        drop(ledger);
        db.execute_batch("PRAGMA ignore_check_constraints=ON;")
            .unwrap();
        corrupt_fixture(
            &db,
            "request_events_no_update",
            &format!("UPDATE request_events SET {assignment} WHERE event_no=3"),
        );
        drop(db);

        let before = fs::read(&path).unwrap();
        assert_eq!(
            Ledger::open_existing(&path).err(),
            Some(LedgerError::InvalidSchema),
            "{assignment}"
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}
