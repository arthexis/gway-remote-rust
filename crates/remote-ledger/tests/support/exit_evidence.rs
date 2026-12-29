use super::{
    ORDINARY, Scratch, claim, corrupt_fixture, fixture_binding, id, probe, reserve,
    worker_reconciliation::{active, cancel, ordinary_peer, reply, result},
};
use remote_ledger::{
    ClaimOutcome, DispatchEvidence, Ledger, LedgerError, LedgerState, RequestBinding,
    WorkerEvidence,
};
use remote_protocol::{NodeReply, RequestId, ShellCommand, TerminalState};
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

fn elevated_binding() -> RequestBinding {
    RequestBinding::execution_with_become(
        fixture_binding(1, ORDINARY).owner().clone(),
        &ShellCommand::new("synthetic-elevated-intent".into()).unwrap(),
        None,
        true,
    )
    .unwrap()
}

#[test]
fn sql_rejects_unproven_elevated_dispatch_and_worker_exit_evidence() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut ledger = Ledger::create_new(&path).unwrap();
    let binding = elevated_binding();
    let reserved = reserve(&mut ledger, &binding);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON;")
        .unwrap();
    let before = fs::read(&path).unwrap();

    for (state, evidence, origin, code) in [
        ("dispatching", "none", "dispatch", None),
        ("dispatched", "running", "worker", None),
        ("uncertain", "none", "dispatch", None),
        ("failed", "terminal_status", "worker", None),
        ("succeeded", "terminal_result", "worker", Some(0)),
    ] {
        let err = db.execute(
            "INSERT INTO request_events (request_id,event_no,state,worker_evidence,cancel_requested,observed_at,origin,legacy_exit_code)
             VALUES (?1,2,?2,?3,0,120,?4,?5)",
            rusqlite::params![id(&binding).to_string(), state, evidence, origin, code],
        ).unwrap_err();
        assert_eq!(
            err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation),
            "{state}"
        );
    }
    assert_eq!(ledger.get(id(&binding)).unwrap(), Some(reserved));
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn corrupted_elevation_history_fails_closed_in_live_lookup_and_on_reopen() {
    for (state, evidence, origin, code) in [
        ("dispatched", "none", "dispatch", "NULL"),
        ("succeeded", "terminal_result", "worker", "0"),
    ] {
        let scratch = Scratch::new();
        let path = scratch.ledger();
        let mut opened = Ledger::create_new(&path).unwrap();
        let binding = elevated_binding();
        let rid = id(&binding);
        reserve(&mut opened, &binding);
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON;")
            .unwrap();

        // Restore the authoritative trigger DDL so only the history is corrupt.
        corrupt_fixture(&db, "events_append", &format!(
            "INSERT INTO request_events (request_id,event_no,state,worker_evidence,cancel_requested,observed_at,origin,legacy_exit_code)
             VALUES ('{rid}',2,'{state}','{evidence}',0,120,'{origin}',{code})"
        ));
        drop(db);
        let corrupt = fs::read(&path).unwrap();
        assert_eq!(opened.get(rid), Err(LedgerError::InvalidSchema), "{state}");
        assert_eq!(
            opened.private_payload(&ordinary_peer(), rid),
            Err(LedgerError::InvalidSchema)
        );
        drop(opened);
        assert_eq!(
            Ledger::open_existing(&path).err(),
            Some(LedgerError::InvalidSchema),
            "{state}"
        );
        assert_eq!(fs::read(&path).unwrap(), corrupt);
    }
}

#[test]
fn elevated_intent_expires_at_deadline_without_claim_or_worker_evidence() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut ledger = Ledger::create_new(&path).unwrap();
    let binding = elevated_binding();
    let rid = id(&binding);
    let reserved = reserve(&mut ledger, &binding);
    assert!(matches!(
        ledger.claim(&binding, 199),
        Err(LedgerError::ElevationUnsupported)
    ));
    assert_eq!(ledger.get(rid).unwrap(), Some(reserved));

    let ClaimOutcome::Prior(expired) = ledger.claim(&binding, 200).unwrap() else {
        panic!("elevated intent won a claim at its deadline");
    };
    assert_eq!(expired.state(), LedgerState::ExpiredBeforeDispatch);
    assert_eq!(expired.worker_evidence(), WorkerEvidence::None);
    assert_eq!(expired.legacy_exit_code(), None);
    assert!(expired.binding().become_requested());
    assert_eq!(expired.updated_at(), 200);
    assert!(
        matches!(ledger.claim(&binding, 210).unwrap(), ClaimOutcome::Prior(prior) if prior == expired)
    );
    drop(ledger);
    let reopened = Ledger::open_existing(&path).unwrap();
    assert_eq!(reopened.get(rid).unwrap(), Some(expired));

    let db = probe(&path);
    let mut stmt = db.prepare("SELECT state,origin,legacy_exit_code FROM request_history WHERE request_id=?1 ORDER BY event_no").unwrap();
    let history = stmt
        .query_map([rid.to_string()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<i32>>(2)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        history,
        [
            ("reserved".into(), "reservation".into(), None),
            ("expired_before_dispatch".into(), "dispatch".into(), None),
        ]
    );
}
