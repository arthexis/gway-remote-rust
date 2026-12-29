use super::{
    DEPLOYMENT, KEY, ORDINARY, PROFILED, Scratch, claim, expect_prior, fixture_binding, id, probe,
    reserve,
};
use remote_auth::{
    AuthError, AuthenticatedNodeCall, CredentialId, CredentialRecord, CredentialScope,
    CredentialSnapshot, EnrollmentSnapshot, NodeClass, NodeEnrollment, NodeIntent, ObservedPeer,
    PinnedEndpoint, PrincipalId, authorize_core, resolve_node_route,
};
use remote_ledger::{
    ClaimOutcome, DispatchEvidence, Ledger, LedgerError, LedgerState, WorkerEvidence,
};
use remote_protocol::{
    ExecutionProfile, LegacyRequest, NodeId, NodeReply, ProfileBinding, ProfileWireVersion,
    RequestId, StartRejection, TerminalState,
};
use serde_json::{Value, json};
use std::{fs, net::Ipv4Addr, sync::Barrier, thread};

const NODE: &str = "test-node-a";
const OTHER: &str = "test-node-b";
const OTHER_KEY: &str = "55135d64e407d3aa426fac90e3695dcdb63447a044805b6aea21341f56f335d2";
const NOW: i64 = 100;

struct Credentials(CredentialId);

impl CredentialSnapshot for Credentials {
    fn authenticate_leaf(&self, presented: &str) -> Result<CredentialId, AuthError> {
        assert_eq!(presented, "synthetic-authority");
        Ok(self.0)
    }

    fn record(&self, id: CredentialId) -> Result<Option<CredentialRecord>, AuthError> {
        assert_eq!(id, self.0);
        Ok(Some(CredentialRecord {
            id,
            scope: CredentialScope::Execute,
            expires_at: NOW + 500,
            revoked: false,
            parent: None,
        }))
    }

    fn operator_binding(&self, root: CredentialId) -> Result<Option<PrincipalId>, AuthError> {
        assert_eq!(root, self.0);
        Ok(None)
    }
}

struct Enrollment(PinnedEndpoint, NodeClass);

impl EnrollmentSnapshot for Enrollment {
    fn resolve(&self, node: &NodeId) -> Result<Option<NodeEnrollment>, AuthError> {
        assert_eq!(node, self.0.node());
        Ok(Some(NodeEnrollment::Attested {
            endpoint: self.0.clone(),
            class: self.1,
            identity_valid_until: NOW + 500,
        }))
    }
}

pub(super) fn peer(user: u8, node: &str, key: &str, intent: NodeIntent) -> AuthenticatedNodeCall {
    peer_with_class(user, node, key, intent, NodeClass::Managed)
}

pub(super) fn peer_with_class(
    user: u8,
    node: &str,
    key: &str,
    intent: NodeIntent,
    class: NodeClass,
) -> AuthenticatedNodeCall {
    let store = Credentials(format!("{user:024x}").parse().unwrap());
    let principal =
        authorize_core(&store, "synthetic-authority", intent.required_access(), NOW).unwrap();
    let endpoint = PinnedEndpoint::new(
        node.parse().unwrap(),
        Ipv4Addr::new(10, 254, 240, 11),
        key.parse().unwrap(),
    )
    .unwrap();
    let inventory = Enrollment(endpoint.clone(), class);
    resolve_node_route(&inventory, principal, endpoint.node(), intent, NOW)
        .unwrap()
        .authenticate_peer(
            &inventory,
            principal,
            &ObservedPeer::from_verified_transport(endpoint),
            NOW,
        )
        .unwrap()
}

pub(super) fn ordinary_peer() -> AuthenticatedNodeCall {
    peer(1, NODE, KEY, NodeIntent::OrdinaryExecution)
}

pub(super) fn reply(
    node: &str,
    rid: RequestId,
    operation: &str,
    profile: Option<ProfileBinding>,
    fields: Value,
) -> NodeReply {
    let mut request = json!({
        "node": node, "request_id": rid.to_string(),
        "operation": if profile.is_some() { format!("{operation}_profile") } else { operation.to_owned() },
    });
    let mut receipt = json!({"node": node, "request_id": rid.to_string()});
    for (key, value) in fields.as_object().unwrap() {
        receipt[key] = value.clone();
    }
    if operation == "result" {
        request["cursor"] = json!(0);
    }
    if operation == "submit" {
        request["command"] = json!("synthetic payload");
        if let Some(profile) = profile {
            request["profile"] = json!(profile.profile().wire_name());
        }
    }
    if let Some(profile) = profile {
        for frame in [&mut request, &mut receipt] {
            frame["runtime_seconds"] = json!(profile.runtime_seconds());
            frame["profile_version"] = json!(profile.version().number());
            if profile.version() == ProfileWireVersion::RuntimeAndMemory {
                frame["memory_max_bytes"] = json!(profile.memory_bytes().get());
            }
        }
    }
    let request = LegacyRequest::decode(&serde_json::to_vec(&request).unwrap()).unwrap();
    NodeReply::decode_for(&request, &serde_json::to_vec(&receipt).unwrap()).unwrap()
}

pub(super) fn result(status: &str) -> Value {
    json!({"schema": 1, "status": status, "stdout": "", "stderr": "", "truncated": false,
           "cursor": null, "exit_code": (status == "succeeded").then_some(0),
           "started_at": null, "finished_at": null})
}

pub(super) fn active(rid: RequestId, status: &str, cancel: bool) -> NodeReply {
    let mut fields = result(status);
    fields["progress"] =
        json!({"resume_cursor": 0, "available_bytes": 0, "cancel_requested": cancel});
    reply(NODE, rid, "result", None, fields)
}

pub(super) fn cancel(rid: RequestId, status: &str) -> NodeReply {
    reply(NODE, rid, "cancel", None, json!({"status": status}))
}

#[test]
fn worker_reply_requires_original_peer_owner_family_node_id_and_exact_profile() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut ledger = Ledger::create_new(&path).unwrap();
    let binding = fixture_binding(1, PROFILED);
    let foreign = fixture_binding(2, PROFILED);
    let rid = id(&binding);
    let profile = binding.profile();
    let claimant = peer(1, NODE, KEY, NodeIntent::ProfiledExecution);
    reserve(&mut ledger, &binding);
    reserve(&mut ledger, &foreign);
    let _claim = claim(&mut ledger, &binding, 110);
    let expected = ledger.get(rid).unwrap().unwrap();
    let matched_reply = reply(NODE, rid, "result", profile, result("running"));

    for call in [
        peer(2, NODE, KEY, NodeIntent::ProfiledExecution),
        peer(1, OTHER, KEY, NodeIntent::ProfiledExecution),
        peer(1, NODE, OTHER_KEY, NodeIntent::ProfiledExecution),
        ordinary_peer(),
    ] {
        assert_eq!(
            ledger.reconcile_worker(&call, rid, &matched_reply, 150),
            Err(LedgerError::BindingMismatch)
        );
    }
    for receipt in [
        reply(OTHER, rid, "result", profile, result("running")),
        reply(NODE, id(&foreign), "result", profile, result("running")),
        reply(NODE, rid, "result", None, result("running")),
        reply(
            NODE,
            rid,
            "result",
            Some(ProfileBinding::new(
                ExecutionProfile::Extended,
                ProfileWireVersion::RuntimeOnly,
            )),
            result("running"),
        ),
        reply(
            NODE,
            rid,
            "result",
            Some(ProfileBinding::new(
                ExecutionProfile::Standard,
                ProfileWireVersion::RuntimeAndMemory,
            )),
            result("running"),
        ),
    ] {
        assert_eq!(
            ledger.reconcile_worker(&claimant, rid, &receipt, 150),
            Err(LedgerError::BindingMismatch)
        );
    }
    assert_eq!(
        ledger.reconcile_worker(&claimant, id(&foreign), &matched_reply, 150),
        Err(LedgerError::BindingMismatch)
    );
    assert_eq!(ledger.get(rid).unwrap(), Some(expected));
    let matched = ledger
        .reconcile_worker(&claimant, rid, &matched_reply, 150)
        .unwrap();
    assert_eq!(matched.binding(), &binding);
    assert_eq!(matched.worker_evidence(), WorkerEvidence::Running);

    let deployment = fixture_binding(3, DEPLOYMENT);
    reserve(&mut ledger, &deployment);
    let _claim = claim(&mut ledger, &deployment, 110);
    let call = peer(1, NODE, KEY, NodeIntent::DeploymentExecute);
    assert_eq!(
        ledger.reconcile_worker(
            &call,
            id(&deployment),
            &active(id(&deployment), "running", false),
            150
        ),
        Err(LedgerError::BindingMismatch),
    );
}

#[test]
fn worker_observation_does_not_create_or_override_a_missing_or_rejected_dispatch() {
    let scratch = Scratch::new();
    let mut ledger = Ledger::create_new(&scratch.ledger()).unwrap();
    let call = ordinary_peer();
    for (index, state) in [
        (1, LedgerState::Reserved),
        (2, LedgerState::ExpiredBeforeDispatch),
        (3, LedgerState::Rejected(StartRejection::CapacityExhausted)),
    ] {
        let binding = fixture_binding(index, ORDINARY);
        let rid = id(&binding);
        let terminal = cancel(rid, "cancelled");
        assert_eq!(
            ledger.reconcile_worker(&call, rid, &terminal, 120),
            Err(LedgerError::UnknownRequest)
        );
        reserve(&mut ledger, &binding);
        match state {
            LedgerState::ExpiredBeforeDispatch => {
                assert!(matches!(
                    ledger.claim(&binding, 200).unwrap(),
                    ClaimOutcome::Prior(_)
                ));
            }
            LedgerState::Rejected(reason) => {
                let claim = claim(&mut ledger, &binding, 110);
                ledger
                    .record_dispatch(claim, DispatchEvidence::Rejected(reason), 120)
                    .unwrap();
            }
            _ => (),
        }
        let original = ledger.get(rid).unwrap().unwrap();
        assert_eq!(original.state(), state);
        for receipt in [
            terminal,
            active(rid, "running", false),
            cancel(rid, "cancel_requested"),
        ] {
            assert_eq!(
                ledger.reconcile_worker(&call, rid, &receipt, 220),
                Err(LedgerError::InvalidTransition)
            );
        }
        assert_eq!(ledger.get(rid).unwrap(), Some(original));
    }

    let claimed = fixture_binding(4, ORDINARY);
    reserve(&mut ledger, &claimed);
    let _claim = claim(&mut ledger, &claimed, 110);
    let ack = reply(
        NODE,
        id(&claimed),
        "submit",
        None,
        json!({"status":"accepted"}),
    );
    assert_eq!(
        ledger.reconcile_worker(&call, id(&claimed), &ack, 120),
        Err(LedgerError::InvalidTransition)
    );
    assert_eq!(
        ledger.get(id(&claimed)).unwrap().unwrap().state(),
        LedgerState::Dispatching
    );
}

#[test]
fn active_results_resolve_uncertain_dispatch_and_never_replay_or_demote_running() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let call = ordinary_peer();
    let mut ledger = Ledger::create_new(&path).unwrap();
    let mut expected = Vec::new();
    for (i, uncertain) in [(1, false), (2, true)] {
        let binding = fixture_binding(i, ORDINARY);
        let rid = id(&binding);
        reserve(&mut ledger, &binding);
        let won = claim(&mut ledger, &binding, 110);
        if uncertain {
            ledger
                .record_dispatch(won, DispatchEvidence::Uncertain, 115)
                .unwrap();
        }
        let queued = active(rid, "queued", false);
        let running = active(rid, "running", false);
        let snapshot = ledger.reconcile_worker(&call, rid, &queued, 120).unwrap();
        assert_eq!(snapshot.state(), LedgerState::Dispatched);
        assert_eq!(snapshot.worker_evidence(), WorkerEvidence::Queued);
        let stronger = ledger.reconcile_worker(&call, rid, &running, 130).unwrap();
        assert_eq!(stronger.worker_evidence(), WorkerEvidence::Running);
        assert_eq!(
            ledger.reconcile_worker(&call, rid, &queued, 140).unwrap(),
            stronger
        );
        assert_eq!(
            ledger.reconcile_worker(&call, rid, &running, 150).unwrap(),
            stronger
        );
        assert_eq!(stronger.updated_at(), 130);
        expect_prior(&mut ledger, &binding, 160, &stronger);
        expected.push((binding, stronger));
    }
    drop(ledger);
    let mut reopened = Ledger::open_existing(&path).unwrap();
    for (binding, snapshot) in expected {
        assert_eq!(reopened.get(id(&binding)).unwrap(), Some(snapshot.clone()));
        expect_prior(&mut reopened, &binding, 210, &snapshot);
    }
}

#[test]
fn cancel_requested_and_active_progress_are_distinct_from_terminal_cancel() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut ledger = Ledger::create_new(&path).unwrap();
    let call = ordinary_peer();
    for (index, progress_flag) in [(1, false), (2, true)] {
        let binding = fixture_binding(index, ORDINARY);
        let rid = id(&binding);
        reserve(&mut ledger, &binding);
        let _claim = claim(&mut ledger, &binding, 110);
        let receipt = if progress_flag {
            active(rid, "running", true)
        } else {
            cancel(rid, "cancel_requested")
        };
        let pending = ledger.reconcile_worker(&call, rid, &receipt, 120).unwrap();
        assert_eq!(pending.state(), LedgerState::Dispatched);
        assert_eq!(
            pending.worker_evidence(),
            if progress_flag {
                WorkerEvidence::Running
            } else {
                WorkerEvidence::None
            }
        );
        assert!(pending.cancel_requested());
        let stronger = ledger
            .reconcile_worker(&call, rid, &active(rid, "running", false), 130)
            .unwrap();
        assert!(stronger.cancel_requested());
        let terminal = ledger
            .reconcile_worker(&call, rid, &cancel(rid, "cancelled"), 140)
            .unwrap();
        assert_eq!(
            terminal.state(),
            LedgerState::Terminal(TerminalState::Cancelled)
        );
        assert_eq!(terminal.worker_evidence(), WorkerEvidence::TerminalStatus);
        assert!(terminal.cancel_requested());
        assert_eq!(
            ledger
                .reconcile_worker(&call, rid, &cancel(rid, "cancel_requested"), 150)
                .unwrap(),
            terminal
        );
    }
}

#[test]
fn terminal_receipts_are_immutable_and_expired_evidence_cannot_reopen_after_restart() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut ledger = Ledger::create_new(&path).unwrap();
    let call = ordinary_peer();
    let binding = fixture_binding(1, ORDINARY);
    let rid = id(&binding);
    reserve(&mut ledger, &binding);
    let _claim = claim(&mut ledger, &binding, 110);

    let status = ledger
        .reconcile_worker(&call, rid, &cancel(rid, "succeeded"), 120)
        .unwrap();
    assert_eq!(status.worker_evidence(), WorkerEvidence::TerminalStatus);
    assert!(!status.cancel_requested());
    let mut output = result("succeeded");
    output["stdout"] = json!("synthetic-output-do-not-persist-6d92");
    let full = reply(NODE, rid, "result", None, output);
    let detailed = ledger.reconcile_worker(&call, rid, &full, 130).unwrap();
    assert_eq!(detailed.worker_evidence(), WorkerEvidence::TerminalResult);
    assert_eq!(
        ledger.reconcile_worker(&call, rid, &full, 140).unwrap(),
        detailed
    );

    let mut tombstone = result("succeeded");
    tombstone["exit_code"] = Value::Null;
    tombstone["truncated"] = json!(true);
    tombstone["result_available"] = json!(false);
    tombstone["reason"] = json!("result_expired");
    let expired = reply(NODE, rid, "result", None, tombstone);
    let final_state = ledger.reconcile_worker(&call, rid, &expired, 150).unwrap();
    assert_eq!(
        final_state.worker_evidence(),
        WorkerEvidence::TerminalExpired
    );
    assert_eq!(
        final_state.state(),
        LedgerState::Terminal(TerminalState::Succeeded)
    );
    drop(ledger);

    let bytes = fs::read(&path).unwrap();
    let marker = b"synthetic-output-do-not-persist-6d92";
    assert!(!bytes.windows(marker.len()).any(|window| window == marker));
    let observer = probe(&path);
    let version = || {
        observer
            .pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    let mut reopened = Ledger::open_existing(&path).unwrap();
    assert_eq!(reopened.get(rid).unwrap(), Some(final_state.clone()));
    for delayed in [
        full,
        expired,
        cancel(rid, "cancel_requested"),
        cancel(rid, "succeeded"),
    ] {
        assert_eq!(
            reopened
                .reconcile_worker(&call, rid, &delayed, 160)
                .unwrap(),
            final_state
        );
    }
    for contradictory in [cancel(rid, "cancelled"), active(rid, "running", true)] {
        assert_eq!(
            reopened.reconcile_worker(&call, rid, &contradictory, 170),
            Err(LedgerError::InvalidTransition)
        );
    }
    assert_eq!(reopened.get(rid).unwrap(), Some(final_state));
    assert_eq!(version(), before);
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn a_worker_winning_on_another_connection_takes_precedence_over_delayed_start_ack() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut submitter = Ledger::create_new(&path).unwrap();
    let mut observer = Ledger::open_existing(&path).unwrap();
    let call = ordinary_peer();
    for (i, outcome) in [
        (1, DispatchEvidence::Confirmed),
        (2, DispatchEvidence::Uncertain),
        (
            3,
            DispatchEvidence::Rejected(StartRejection::CapacityExhausted),
        ),
    ] {
        let binding = fixture_binding(i, ORDINARY);
        let rid = id(&binding);
        reserve(&mut submitter, &binding);
        let proof = claim(&mut submitter, &binding, 110);
        let observed = if i == 2 {
            cancel(rid, "succeeded")
        } else {
            active(rid, "running", false)
        };
        let expected = observer
            .reconcile_worker(&call, rid, &observed, 120)
            .unwrap();
        let bytes = fs::read(&path).unwrap();
        let actual = submitter.record_dispatch(proof, outcome, 150);
        if i == 3 {
            assert_eq!(actual, Err(LedgerError::InvalidTransition));
        } else {
            assert_eq!(actual.unwrap(), expected);
        }
        assert_eq!(observer.get(rid).unwrap(), Some(expected));
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn simultaneous_conflicting_terminal_receipts_have_one_durable_winner() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut ledger = Ledger::create_new(&path).unwrap();
    let binding = fixture_binding(1, ORDINARY);
    let rid = id(&binding);
    reserve(&mut ledger, &binding);
    let _claim = claim(&mut ledger, &binding, 110);
    let barrier = Barrier::new(2);
    thread::scope(|scope| {
        let observations = ["succeeded", "cancelled"]
            .map(|status| {
                let mut writer = Ledger::open_existing(&path).unwrap();
                let call = ordinary_peer();
                let receipt = cancel(rid, status);
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    writer.reconcile_worker(&call, rid, &receipt, 120)
                })
            })
            .map(|thread| thread.join().unwrap());
        let winner = match observations {
            [Ok(winner), Err(error)] | [Err(error), Ok(winner)] => {
                assert_eq!(error, LedgerError::InvalidTransition);
                winner
            }
            other => panic!("expected exactly one committed terminal receipt, got {other:?}"),
        };
        assert_eq!(ledger.get(rid).unwrap(), Some(winner));
    });
}
