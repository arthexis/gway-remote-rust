use super::{
    KEY, ORDINARY, PLAINTEXT, Scratch, corrupt_fixture, fixture_binding, id, reserve,
    worker_reconciliation::{ordinary_peer, peer, peer_with_class},
};
use remote_auth::{NodeClass, NodeIntent};
use remote_ledger::{Ledger, LedgerError, LedgerState, RequestBinding, ReserveOutcome};
use remote_protocol::{
    ExecutionProfile, GatewayExecArgs, ProfileBinding, ProfileWireVersion, ShellCommand,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;

fn args(options: Value) -> GatewayExecArgs {
    let mut input = json!({
        "node": "test-node-a", "request_id": "00000000000000000000000000000001", "command": PLAINTEXT,
    });
    for (key, value) in options.as_object().unwrap() {
        input[key] = value.clone();
    }
    GatewayExecArgs::decode(&serde_json::to_vec(&input).unwrap()).unwrap()
}

#[test]
fn only_the_current_authenticated_owner_can_read_private_text() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let binding = fixture_binding(1, ORDINARY);
    let rid = id(&binding);
    let mut ledger = Ledger::create_new(&path).unwrap();
    let original = reserve(&mut ledger, &binding);
    drop(ledger);
    let mut reopened = Ledger::open_existing(&path).unwrap();
    let bytes = fs::read(&path).unwrap();

    for foreign in [
        peer(2, "test-node-a", KEY, NodeIntent::OrdinaryExecution),
        peer(1, "test-node-b", KEY, NodeIntent::OrdinaryExecution),
        peer(
            1,
            "test-node-a",
            &"ab".repeat(32),
            NodeIntent::OrdinaryExecution,
        ),
        peer(1, "test-node-a", KEY, NodeIntent::ProfiledExecution),
    ] {
        assert_eq!(
            reopened.private_payload(&foreign, rid),
            Err(LedgerError::BindingMismatch)
        );
    }
    assert_eq!(
        reopened.private_payload(&ordinary_peer(), id(&fixture_binding(2, ORDINARY))),
        Err(LedgerError::UnknownRequest)
    );
    let payload = reopened.private_payload(&ordinary_peer(), rid).unwrap();
    assert_eq!(payload.as_str().as_bytes(), PLAINTEXT.as_bytes());
    for log in [
        format!("{payload:?}"),
        format!("{binding:?}"),
        format!("{original:?}"),
    ] {
        assert!(!log.contains(PLAINTEXT));
    }
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn digest_only_cannot_create_a_binding_and_matching_retry_keeps_the_original_deadline() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut ledger = Ledger::create_new(&path).unwrap();
    let binding = fixture_binding(1, ORDINARY);
    let without_secret = RequestBinding::from_trusted_digest(
        binding.owner().clone(),
        binding.payload_digest(),
        None,
    )
    .unwrap();
    assert_eq!(
        ledger.reserve(&without_secret, 100, 200),
        Err(LedgerError::MissingPayload)
    );
    assert_eq!(ledger.get(id(&binding)).unwrap(), None);
    let snapshot = reserve(&mut ledger, &binding);
    assert_eq!(
        ledger.reserve(&without_secret, 130, 500).unwrap(),
        ReserveOutcome::Prior(snapshot)
    );
}

#[test]
fn become_changes_the_digest_and_never_claims_on_this_transport() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut ledger = Ledger::create_new(&path).unwrap();
    let caller = ordinary_peer();
    let ordinary =
        RequestBinding::authenticated_execution(&caller, &args(json!({})), None).unwrap();
    let no_become =
        RequestBinding::authenticated_execution(&caller, &args(json!({"become": false})), None)
            .unwrap();
    let elevated_args = args(json!({"become": true}));
    let elevated = RequestBinding::authenticated_execution(&caller, &elevated_args, None).unwrap();
    assert_eq!(ordinary, no_become);
    assert_eq!(
        ordinary.payload_digest().to_string(),
        "9b2a3d99572622e9c0d89157c4a1ca41438273d47c0c21641810aa222987866b"
    );
    assert_eq!(
        elevated.payload_digest().to_string(),
        "05b0b0775ca47f1f67dc931d40a4a3d0050cce557ad93cdbbf506de809ea3129"
    );
    assert!(elevated.become_requested());
    let relay = peer_with_class(
        1,
        "test-node-a",
        KEY,
        NodeIntent::OrdinaryExecution,
        NodeClass::RestrictedRelay,
    );
    assert_eq!(
        RequestBinding::authenticated_execution(&relay, &elevated_args, None),
        Err(LedgerError::ElevationUnsupported)
    );
    assert_eq!(
        RequestBinding::authenticated_execution(&relay, &args(json!({})), None).unwrap(),
        ordinary
    );

    let snapshot = reserve(&mut ledger, &elevated);
    assert_eq!(snapshot.state(), LedgerState::Reserved);
    assert!(snapshot.binding().become_requested());
    assert_eq!(
        ledger.reserve(&ordinary, 110, 250),
        Err(LedgerError::BindingMismatch)
    );
    assert!(matches!(
        ledger.claim(&ordinary, 120),
        Err(LedgerError::BindingMismatch)
    ));
    assert!(matches!(
        ledger.claim(&elevated, 120),
        Err(LedgerError::ElevationUnsupported)
    ));
    assert_eq!(ledger.get(id(&elevated)).unwrap(), Some(snapshot));
    assert_eq!(
        ledger
            .private_payload(&caller, id(&elevated))
            .unwrap()
            .as_str(),
        PLAINTEXT
    );
}

#[test]
fn authenticated_binding_checks_node_family_and_profile_selection() {
    let profiled = peer(1, "test-node-a", KEY, NodeIntent::ProfiledExecution);
    let standard = ProfileBinding::new(
        ExecutionProfile::Standard,
        ProfileWireVersion::RuntimeAndMemory,
    );
    let extended = ProfileBinding::new(
        ExecutionProfile::Extended,
        ProfileWireVersion::RuntimeAndMemory,
    );
    let explicit = args(json!({"profile":"standard"}));
    let auto = args(json!({"profile":"auto", "min_runtime_seconds":240, "min_memory_mib":256}));
    for input in [&explicit, &auto] {
        assert_eq!(
            RequestBinding::authenticated_execution(&profiled, input, Some(standard))
                .unwrap()
                .profile(),
            Some(standard)
        );
    }
    assert_eq!(
        RequestBinding::authenticated_execution(&profiled, &explicit, Some(extended)),
        Err(LedgerError::BindingMismatch)
    );
    assert_eq!(
        RequestBinding::authenticated_execution(&ordinary_peer(), &explicit, Some(standard)),
        Err(LedgerError::BindingMismatch)
    );
    assert_eq!(
        RequestBinding::authenticated_execution(
            &profiled,
            &args(json!({"node":"test-node-b", "profile":"standard"})),
            Some(standard)
        ),
        Err(LedgerError::BindingMismatch)
    );
}

#[test]
fn immutable_payload_and_become_fail_closed_on_corruption() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let binding = fixture_binding(1, ORDINARY);
    let rid = id(&binding);
    let mut ledger = Ledger::create_new(&path).unwrap();
    let snapshot = reserve(&mut ledger, &binding);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=OFF;")
        .unwrap();
    for sql in [
        "UPDATE requests SET become_requested=1",
        "UPDATE request_payloads SET payload='wrong'",
        "DELETE FROM request_payloads",
        "REPLACE INTO request_payloads SELECT * FROM request_payloads",
        "INSERT INTO request_payloads (request_id,payload) VALUES ('fixture-orphan','opaque')",
    ] {
        assert!(db.execute(sql, []).is_err(), "{sql}");
    }

    corrupt_fixture(
        &db,
        "request_payloads_no_update",
        "UPDATE request_payloads SET payload='synthetic-tampered-data'",
    );
    assert_eq!(ledger.get(rid).unwrap(), Some(snapshot.clone()));
    assert_eq!(
        ledger.private_payload(&ordinary_peer(), rid),
        Err(LedgerError::InvalidSchema)
    );
    assert!(matches!(
        ledger.claim(&binding, 120),
        Err(LedgerError::InvalidSchema)
    ));
    assert_eq!(ledger.get(rid).unwrap(), Some(snapshot));
    corrupt_fixture(
        &db,
        "request_payloads_no_delete",
        "DELETE FROM request_payloads",
    );
    assert_eq!(
        ledger.private_payload(&ordinary_peer(), rid),
        Err(LedgerError::MissingPayload)
    );
    assert!(matches!(
        ledger.claim(&binding, 120),
        Err(LedgerError::MissingPayload)
    ));
    drop((db, ledger));
    assert_eq!(
        Ledger::open_existing(&path).err(),
        Some(LedgerError::InvalidSchema)
    );
}

#[test]
fn canonical_deployment_payload_is_private_and_family_bound_after_reopen() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let binding = fixture_binding(1, super::DEPLOYMENT);
    let rid = id(&binding);
    let mut ledger = Ledger::create_new(&path).unwrap();
    reserve(&mut ledger, &binding);
    drop(ledger);
    let mut reopened = Ledger::open_existing(&path).unwrap();
    let deployment = peer(1, "test-node-a", KEY, NodeIntent::DeploymentExecute);
    let payload = reopened.private_payload(&deployment, rid).unwrap();
    assert_eq!(
        payload.as_str(),
        r#"deployment:["synthetic_app","0123456789abcdef0123456789abcdef01234567"]"#
    );
    assert!(!format!("{payload:?}").contains("synthetic_app"));
    assert_eq!(
        reopened.private_payload(&ordinary_peer(), rid),
        Err(LedgerError::BindingMismatch)
    );
    let ordinary = RequestBinding::execution(
        fixture_binding(1, ORDINARY).owner().clone(),
        &ShellCommand::new(payload.as_str().to_owned()).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(ordinary.payload_digest(), binding.payload_digest());
    assert_ne!(ordinary, binding);
    assert_eq!(
        reopened.reserve(&ordinary, 120, 240),
        Err(LedgerError::BindingMismatch)
    );
}

#[test]
fn authenticated_auto_binding_checks_effective_profile_memory_and_runtime() {
    let caller = peer(1, "test-node-a", KEY, NodeIntent::ProfiledExecution);
    let strict = args(json!({"profile":"auto", "min_runtime_seconds":240, "min_memory_mib":256}));
    let fits_v2 = args(json!({"profile":"auto", "min_runtime_seconds":240, "min_memory_mib":128}));
    let extended_runtime =
        args(json!({"profile":"auto", "min_runtime_seconds":301, "min_memory_mib":128}));

    for profile in [ExecutionProfile::Standard, ExecutionProfile::Extended] {
        let v2 = ProfileBinding::new(profile, ProfileWireVersion::RuntimeOnly);
        let v3 = ProfileBinding::new(profile, ProfileWireVersion::RuntimeAndMemory);
        assert_eq!(
            RequestBinding::authenticated_execution(&caller, &strict, Some(v2)),
            Err(LedgerError::BindingMismatch),
            "{profile:?} v2 supplies only 128 MiB"
        );
        for (request, expected) in [(&strict, v3), (&fits_v2, v2)] {
            let binding =
                RequestBinding::authenticated_execution(&caller, request, Some(expected)).unwrap();
            assert_eq!(binding.profile(), Some(expected));
        }
        let runtime_result =
            RequestBinding::authenticated_execution(&caller, &extended_runtime, Some(v2));
        if profile == ExecutionProfile::Standard {
            assert_eq!(runtime_result, Err(LedgerError::BindingMismatch));
        } else {
            assert_eq!(runtime_result.unwrap().profile(), Some(v2));
        }
    }
}
