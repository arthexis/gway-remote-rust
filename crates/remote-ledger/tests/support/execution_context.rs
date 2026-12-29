use super::{
    KEY, ORDINARY, PLAINTEXT, Scratch, corrupt_fixture, fixture_binding, id, reserve,
    worker_reconciliation::{cancel, ordinary_peer, peer, peer_with_class},
};
use remote_auth::{NodeClass, NodeIntent};
use remote_ledger::{
    ClaimOutcome, Ledger, LedgerError, LedgerState, RequestBinding, ReserveOutcome, WorkerEvidence,
};
use remote_protocol::GatewayExecArgs;
use rusqlite::Connection;
use serde_json::{Value, json};

const CWD: &str = "/fixture-dir-private";
const SECRET: &str = "opaque-env-value-π\n";

fn args(fields: Value) -> GatewayExecArgs {
    let mut envelope = json!({
        "node": "test-node-a", "request_id": "00000000000000000000000000000001", "command": PLAINTEXT,
    });
    for (key, value) in fields.as_object().unwrap() {
        envelope[key] = value.clone();
    }
    GatewayExecArgs::decode(&serde_json::to_vec(&envelope).unwrap()).unwrap()
}

fn contextual_binding() -> RequestBinding {
    let args = args(json!({"cwd": CWD, "envs": {"Z_PRIVATE": SECRET, "A_EMPTY": ""}}));
    RequestBinding::authenticated_execution(&ordinary_peer(), &args, None).unwrap()
}

#[test]
fn empty_context_is_legacy_and_context_order_does_not_change_identity() {
    let ordinary = fixture_binding(1, ORDINARY);
    for options in [json!({}), json!({"envs":{}})] {
        let empty = RequestBinding::authenticated_execution(&ordinary_peer(), &args(options), None)
            .unwrap();
        assert_eq!(empty, ordinary);
        assert_eq!(
            empty.payload_digest().to_string(),
            "9b2a3d99572622e9c0d89157c4a1ca41438273d47c0c21641810aa222987866b"
        );
    }
    let contextual = contextual_binding();
    let swapped = args(json!({"envs": {"A_EMPTY": "", "Z_PRIVATE": SECRET}, "cwd": CWD}));
    let same = RequestBinding::authenticated_execution(&ordinary_peer(), &swapped, None).unwrap();
    assert_ne!(ordinary.payload_digest(), contextual.payload_digest());
    assert_eq!(
        contextual.payload_digest().to_string(),
        "54f4c9bd5a1f405b33b1eae84960d6beefb297caece1235ddf1725cbac0db021"
    );
    assert_eq!(contextual, same);

    let scratch = Scratch::new();
    let mut ledger = Ledger::create_new(&scratch.ledger()).unwrap();
    let original = reserve(&mut ledger, &contextual);
    assert_eq!(
        ledger.reserve(&same, 120, 500).unwrap(),
        ReserveOutcome::Prior(original)
    );
    for changed in [
        ordinary,
        RequestBinding::authenticated_execution(
            &ordinary_peer(),
            &args(json!({"cwd":CWD,"envs":{"Z_PRIVATE":"different","A_EMPTY":""}})),
            None,
        )
        .unwrap(),
    ] {
        assert_eq!(
            ledger.reserve(&changed, 120, 300),
            Err(LedgerError::BindingMismatch)
        );
        assert!(matches!(
            ledger.claim(&changed, 120),
            Err(LedgerError::BindingMismatch)
        ));
    }
}

#[test]
fn private_context_is_owner_checked_and_canonical_bytes_are_verified() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let binding = contextual_binding();
    let rid = id(&binding);
    let mut ledger = Ledger::create_new(&path).unwrap();
    let snapshot = reserve(&mut ledger, &binding);
    drop(ledger);
    let mut reopened = Ledger::open_existing(&path).unwrap();
    for other in [
        peer(2, "test-node-a", KEY, NodeIntent::OrdinaryExecution),
        peer(1, "test-node-a", KEY, NodeIntent::ProfiledExecution),
    ] {
        assert_eq!(
            reopened.private_payload(&other, rid),
            Err(LedgerError::BindingMismatch)
        );
    }
    let private = reopened.private_payload(&ordinary_peer(), rid).unwrap();
    assert_eq!(private.as_str(), PLAINTEXT);
    assert_eq!(private.context().cwd().unwrap().as_str(), CWD);
    assert_eq!(private.context().envs()["Z_PRIVATE"], SECRET);
    for log in [
        format!("{snapshot:?}"),
        format!("{binding:?}"),
        format!("{private:?}"),
        format!("{:?}", private.context()),
    ] {
        for sensitive in [CWD, "opaque-env-value", "Z_PRIVATE", PLAINTEXT] {
            assert!(!log.contains(sensitive), "{sensitive} escaped redaction");
        }
    }
    let db = Connection::open(&path).unwrap();
    for view in ["request_current", "request_history"] {
        let stmt = db.prepare(&format!("SELECT * FROM {view}")).unwrap();
        let names = stmt.column_names().collect::<Vec<_>>();
        assert!(names.contains(&"context_requested"));
        assert!(
            !names
                .iter()
                .any(|&n| matches!(n, "cwd" | "envs" | "context_json" | "payload"))
        );
        assert_eq!(
            db.query_row(
                &format!("SELECT context_requested FROM {view}"),
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
    }

    for corrupted in [
        // Same decoded data in noncanonical order/spacing.
        r#"{"envs":{"Z_PRIVATE":"opaque-env-value-π\n","A_EMPTY":""}, "cwd":"/fixture-dir-private"}"#,
        r#"{"cwd":"/fixture-dir-private","envs":{"A_EMPTY":"","Z_PRIVATE":"changed"}}"#,
        r#"{ "cwd": null }"#,
    ] {
        corrupt_fixture(
            &db,
            "request_payloads_no_update",
            &format!("UPDATE request_payloads SET context_json='{corrupted}'"),
        );
        assert_eq!(
            reopened.private_payload(&ordinary_peer(), rid),
            Err(LedgerError::InvalidSchema)
        );
        assert_eq!(reopened.get(rid).unwrap(), Some(snapshot.clone()));
    }
    corrupt_fixture(
        &db,
        "request_payloads_no_update",
        "UPDATE request_payloads SET context_json=NULL",
    );
    assert_eq!(
        reopened.private_payload(&ordinary_peer(), rid),
        Err(LedgerError::InvalidSchema)
    );
    drop((db, reopened));
    assert_eq!(
        Ledger::open_existing(&path).err(),
        Some(LedgerError::InvalidSchema)
    );
}

#[test]
fn context_binds_only_managed_calls_and_cannot_dispatch_or_reconcile_legacy_evidence() {
    let relay = peer_with_class(
        1,
        "test-node-a",
        KEY,
        NodeIntent::OrdinaryExecution,
        NodeClass::RestrictedRelay,
    );
    assert_eq!(
        RequestBinding::authenticated_execution(&relay, &args(json!({"envs":{"SAFE":"x"}})), None),
        Err(LedgerError::ExecutionContextUnsupported)
    );
    assert!(
        RequestBinding::authenticated_execution(&relay, &args(json!({"envs":{}})), None).is_ok()
    );
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut ledger = Ledger::create_new(&path).unwrap();
    let binding = contextual_binding();
    let rid = id(&binding);
    let snapshot = reserve(&mut ledger, &binding);
    assert!(matches!(
        ledger.claim(&binding, 199),
        Err(LedgerError::ExecutionContextUnsupported)
    ));
    assert_eq!(
        ledger.reconcile_worker(&ordinary_peer(), rid, &cancel(rid, "succeeded"), 199),
        Err(LedgerError::ExecutionContextUnsupported)
    );
    let db = Connection::open(&path).unwrap();
    for (state, evidence, origin, code) in [
        ("dispatching", "none", "dispatch", None),
        ("succeeded", "terminal_result", "worker", Some(0)),
    ] {
        let err = db
            .execute(
                "INSERT INTO request_events VALUES (?1,2,?2,?3,0,199,?4,?5)",
                rusqlite::params![rid.to_string(), state, evidence, origin, code],
            )
            .unwrap_err();
        assert_eq!(
            err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation)
        );
    }
    assert_eq!(ledger.get(rid).unwrap(), Some(snapshot));
    let ClaimOutcome::Prior(expired) = ledger.claim(&binding, 200).unwrap() else {
        panic!("a contextual request acquired a claim");
    };
    assert_eq!(expired.state(), LedgerState::ExpiredBeforeDispatch);
    assert_eq!(expired.worker_evidence(), WorkerEvidence::None);
    assert_eq!(expired.legacy_exit_code(), None);
    assert!(expired.binding().context_requested());
    drop((db, ledger));
    assert_eq!(
        Ledger::open_existing(&path).unwrap().get(rid).unwrap(),
        Some(expired)
    );
}

#[test]
fn contextual_history_rejects_restored_worker_evidence_and_version_eight() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut ledger = Ledger::create_new(&path).unwrap();
    let binding = contextual_binding();
    let rid = id(&binding);
    reserve(&mut ledger, &binding);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA user_version=8;").unwrap();
    assert_eq!(
        Ledger::open_existing(&path).err(),
        Some(LedgerError::InvalidSchema)
    );
    db.execute_batch("PRAGMA user_version=10;").unwrap();
    assert!(Ledger::open_existing(&path).is_ok());
    corrupt_fixture(
        &db,
        "events_append",
        &format!(
            "INSERT INTO request_events VALUES ('{rid}',2,'succeeded','terminal_result',0,120,'worker',0)"
        ),
    );
    assert_eq!(ledger.get(rid), Err(LedgerError::InvalidSchema));
    drop((db, ledger));
    assert_eq!(
        Ledger::open_existing(&path).err(),
        Some(LedgerError::InvalidSchema)
    );
}

#[test]
fn windows_style_round_trips_privately_and_exact_separators_affect_the_digest() {
    use remote_protocol::WorkingDirectoryStyle;

    let scratch = Scratch::new();
    let path = scratch.ledger();
    let original_path = r"d:/fixture\mixed/../leaf";
    let input = args(json!({"cwd":original_path}));
    let caller = ordinary_peer();
    let binding = RequestBinding::authenticated_execution(&caller, &input, None).unwrap();
    let other_input = args(json!({"cwd":r"d:\fixture\mixed\..\leaf"}));
    let equivalent_spelling =
        RequestBinding::authenticated_execution(&caller, &other_input, None).unwrap();
    assert_ne!(
        binding.payload_digest(),
        equivalent_spelling.payload_digest()
    );

    let mut ledger = Ledger::create_new(&path).unwrap();
    let snapshot = reserve(&mut ledger, &binding);
    drop(ledger);
    let mut reopened = Ledger::open_existing(&path).unwrap();
    let private = reopened.private_payload(&caller, id(&binding)).unwrap();
    let cwd = private.context().cwd().unwrap();
    assert_eq!(cwd.style(), WorkingDirectoryStyle::WindowsDrive);
    assert_eq!(cwd.as_str(), original_path);
    assert_eq!(reopened.get(id(&binding)).unwrap(), Some(snapshot));
    assert!(matches!(
        reopened.claim(&binding, 120),
        Err(LedgerError::ExecutionContextUnsupported)
    ));
}

#[test]
fn stored_mixed_device_path_is_rejected_even_with_its_old_digest() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let caller = ordinary_peer();
    let args = args(json!({"cwd":r"C:\fixture"}));
    let binding = RequestBinding::authenticated_execution(&caller, &args, None).unwrap();
    let rid = id(&binding);
    let mut ledger = Ledger::create_new(&path).unwrap();
    reserve(&mut ledger, &binding);
    drop(ledger);

    // The previous decoder accepted this spelling. Supply its matching
    // digest so the test isolates ingress validation on the persisted path.
    let db = Connection::open(&path).unwrap();
    corrupt_fixture(
        &db,
        "request_payloads_no_update",
        r#"UPDATE request_payloads SET context_json='{"cwd":"/\\?\\C:\\fixture"}'"#,
    );
    corrupt_fixture(
        &db,
        "requests_no_update",
        "UPDATE requests SET payload_digest='068e15d68aa70901259a8ca1a8a22d29cffd2534cb9a2981572d421f893a6cf4'",
    );
    drop(db);

    let mut reopened = Ledger::open_existing(&path).unwrap();
    assert_eq!(
        reopened.private_payload(&caller, rid),
        Err(LedgerError::InvalidSchema)
    );
}
