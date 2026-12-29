use remote_protocol::{
    CancelObservation, ExecutionProfile, GatewayCancelArgs, GatewayCancelObservation,
    GatewayExecArgs, GatewayJobBinding, GatewayRejection, GatewayResultArgs,
    GatewayResultObservation, GatewayStartObservation, GatewayStartReceipt, LedgerObservation,
    ProfileBinding, ProfileWireVersion, ProtocolError, ResultObservation, TerminalState,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/gateway_execution_receipts.jsonl");
const NODE: &str = "gway-999";
const ID: &str = "0123456789abcdef0123456789abcdef";

fn cases() -> impl Iterator<Item = Value> {
    FIXTURES
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
}

fn fixture(name: &str) -> Value {
    cases().find(|case| case["name"] == name).unwrap()
}

fn encode(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

fn binding(case: &Value) -> GatewayJobBinding {
    let version = if case["binding"]["memory_max_bytes"].is_null() {
        ProfileWireVersion::RuntimeOnly
    } else {
        ProfileWireVersion::RuntimeAndMemory
    };
    let profile = match case["binding"]["profile"].as_str() {
        None => None,
        Some("standard") => Some(ProfileBinding::new(ExecutionProfile::Standard, version)),
        Some("extended") => Some(ProfileBinding::new(ExecutionProfile::Extended, version)),
        other => panic!("unexpected fixture profile {other:?}"),
    };
    GatewayJobBinding::new(NODE.parse().unwrap(), ID.parse().unwrap(), profile)
}

fn start(args: &Value, reply: &Value) -> Result<GatewayStartReceipt, ProtocolError> {
    GatewayStartReceipt::decode_for(
        &GatewayExecArgs::decode(&encode(args)).unwrap(),
        &encode(reply),
    )
}

#[test]
fn gateway_start_content_distinguishes_ledger_worker_and_compact_replies() {
    use GatewayRejection::{CapacityExhausted, CapacityOrAdmission, DispatchDeadlineExhausted};
    use LedgerObservation::{Dispatched, Terminal, Uncertain};

    for case in cases().filter(|case| case["tool"] == "node_exec") {
        let receipt = start(&case["args"], &case["reply"]).unwrap();
        assert_eq!(receipt.binding(), &binding(&case));
        match (case["name"].as_str().unwrap(), receipt.observation()) {
            (
                "bare_completed" | "profile_v2_replay",
                GatewayStartObservation::Ledger(Terminal(TerminalState::Succeeded)),
            )
            | (
                "bare_dispatched" | "start_explicit" | "start_auto_legacy" | "start_auto_extended",
                GatewayStartObservation::Ledger(Dispatched),
            )
            | ("bare_failed", GatewayStartObservation::Ledger(Terminal(TerminalState::Failed)))
            | ("worker_readiness", GatewayStartObservation::Ledger(Uncertain))
            | (
                "inline_unavailable",
                GatewayStartObservation::InlineUnavailable {
                    ledger: Terminal(TerminalState::Failed),
                },
            )
            | ("start_legacy_rejected", GatewayStartObservation::Rejected(CapacityExhausted))
            | ("start_profile_rejected", GatewayStartObservation::Rejected(CapacityOrAdmission))
            | ("start_deadline", GatewayStartObservation::Rejected(DispatchDeadlineExhausted)) => {}
            (
                "inline_result",
                GatewayStartObservation::InlineResult(ResultObservation::Terminal {
                    state: TerminalState::Succeeded,
                    output,
                    exit_code: Some(0),
                    ..
                }),
            ) => assert_eq!(output.stdout(), "fixture output"),
            (name, actual) => panic!("{name}: unexpected observation {actual:?}"),
        }
    }
}

#[test]
fn configured_budget_must_match_start_binding_and_inline_semantics() {
    let inline = fixture("inline_result");
    let mut args = inline["args"].clone();
    args["wait_seconds"] = json!(0);
    assert_eq!(
        start(&args, &inline["reply"]),
        Err(ProtocolError::InvalidReceipt)
    );
    args = fixture("start_auto_legacy")["args"].clone();
    assert_eq!(
        start(&args, &inline["reply"]),
        Err(ProtocolError::InvalidReceipt)
    );

    let standard = fixture("start_explicit");
    let extended = fixture("start_auto_extended");
    assert_eq!(
        start(&standard["args"], &extended["reply"]),
        Err(ProtocolError::MismatchedReceipt)
    );
    assert_eq!(
        start(&extended["args"], &standard["reply"]),
        Err(ProtocolError::MismatchedReceipt)
    );
    let mut auto = extended["args"].clone();
    auto["min_memory_mib"] = json!(129);
    assert_eq!(
        start(&auto, &extended["reply"]).unwrap().binding(),
        &binding(&extended)
    );

    let mut only_legacy_memory = standard["reply"].clone();
    only_legacy_memory["profile_version"] = json!(2);
    only_legacy_memory
        .as_object_mut()
        .unwrap()
        .remove("memory_max_bytes");
    assert_eq!(
        start(&auto, &only_legacy_memory),
        Err(ProtocolError::MismatchedReceipt)
    );

    let mut contradictory = standard["reply"].clone();
    contradictory["profile"] = json!("extended");
    assert_eq!(
        start(&standard["args"], &contradictory),
        Err(ProtocolError::MismatchedReceipt)
    );
}

#[test]
fn follow_up_gateway_corpus_preserves_unavailable_expired_and_terminal_observations() {
    use GatewayRejection::{CapacityExhausted, CapacityOrAdmission, DispatchDeadlineExhausted};
    use LedgerObservation::{Dispatched, Uncertain};

    for case in cases() {
        let reply = encode(&case["reply"]);
        let original = binding(&case);
        let label = case["name"].as_str().unwrap();
        match case["tool"].as_str().unwrap() {
            "node_result" => {
                let args = GatewayResultArgs::decode(&encode(&case["args"])).unwrap();
                let decoded =
                    GatewayResultObservation::decode_for(args, &original, &reply).unwrap();
                match (label, decoded) {
                    (
                        "result_unavailable",
                        GatewayResultObservation::Unavailable { ledger: Uncertain },
                    )
                    | (
                        "result_profile_unavailable",
                        GatewayResultObservation::Unavailable { ledger: Dispatched },
                    )
                    | (
                        "result_legacy_rejected",
                        GatewayResultObservation::Rejected(CapacityExhausted),
                    )
                    | (
                        "result_profile_rejected",
                        GatewayResultObservation::Rejected(CapacityOrAdmission),
                    )
                    | (
                        "result_expired",
                        GatewayResultObservation::Worker(ResultObservation::Expired {
                            state: TerminalState::Succeeded,
                        }),
                    ) => {}
                    (
                        "result_cursor",
                        GatewayResultObservation::Worker(ResultObservation::Terminal {
                            state: TerminalState::Succeeded,
                            output,
                            ..
                        }),
                    ) => {
                        assert_eq!(args.cursor().get(), 3);
                        assert_eq!(output.stdout(), "ture output");
                    }
                    (_, actual) => panic!("{label}: unexpected result {actual:?}"),
                }
            }
            "node_cancel" => {
                let expected = match label {
                    "cancel_requested" => {
                        GatewayCancelObservation::Worker(CancelObservation::Requested)
                    }
                    "cancel_terminal" => GatewayCancelObservation::Worker(
                        CancelObservation::Terminal(TerminalState::Succeeded),
                    ),
                    "cancel_deadline" => {
                        GatewayCancelObservation::Rejected(DispatchDeadlineExhausted)
                    }
                    _ => panic!("unexpected cancel fixture {label}"),
                };
                let args = GatewayCancelArgs::decode(&encode(&case["args"])).unwrap();
                assert_eq!(
                    GatewayCancelObservation::decode_for(args, &original, &reply),
                    Ok(expected)
                );
            }
            "node_exec" => {}
            tool => panic!("unexpected gateway tool {tool}"),
        }
    }
}

#[test]
fn follow_up_args_allow_only_catalog_fields_and_a_bounded_integer_cursor() {
    let raw = encode(&json!({"request_id": ID}));
    let result = GatewayResultArgs::decode(&raw).unwrap();
    assert_eq!(result.request_id().to_string(), ID);
    assert_eq!(result.cursor().get(), 0);
    assert_eq!(
        GatewayCancelArgs::decode(&raw).unwrap().request_id(),
        result.request_id()
    );

    for cursor in [0, 1_048_576] {
        let result =
            GatewayResultArgs::decode(&encode(&json!({"request_id": ID, "cursor": cursor})))
                .unwrap();
        assert_eq!(result.cursor().get(), cursor);
    }
    for cursor in [
        json!(-1),
        json!(1_048_577),
        json!(1.0),
        json!("0"),
        json!(true),
        Value::Null,
    ] {
        assert_eq!(
            GatewayResultArgs::decode(&encode(&json!({"request_id": ID, "cursor": cursor}))),
            Err(ProtocolError::InvalidCursor)
        );
    }
    for field in ["node", "principal", "profile"] {
        let raw = encode(&json!({"request_id": ID, (field): "not public input"}));
        assert_eq!(
            GatewayCancelArgs::decode(&raw),
            Err(ProtocolError::InvalidFields)
        );
        assert_eq!(
            GatewayResultArgs::decode(&raw),
            Err(ProtocolError::InvalidFields)
        );
    }
    assert_eq!(
        GatewayCancelArgs::decode(&encode(&json!({"request_id": ID, "cursor": 0}))),
        Err(ProtocolError::InvalidFields)
    );
    for request_id in ["", "f", "0123456789ABCDEF0123456789ABCDEF"] {
        let raw = encode(&json!({"request_id": request_id}));
        assert_eq!(
            GatewayCancelArgs::decode(&raw),
            Err(ProtocolError::InvalidRequestId)
        );
        assert_eq!(
            GatewayResultArgs::decode(&raw),
            Err(ProtocolError::InvalidRequestId)
        );
    }
    let repeated = format!(r#"{{"request_id":"{ID}","request\u005fid":"{ID}"}}"#);
    assert_eq!(
        GatewayCancelArgs::decode(repeated.as_bytes()),
        Err(ProtocolError::DuplicateField)
    );
    assert_eq!(
        GatewayResultArgs::decode(repeated.as_bytes()),
        Err(ProtocolError::DuplicateField)
    );
}

#[test]
fn follows_original_identity_profile_and_result_offset() {
    let result = fixture("result_cursor");
    let profile_result = fixture("result_profile_rejected");
    let cancel = fixture("cancel_requested");
    let original = binding(&result);
    let profiled = binding(&profile_result);
    let result_args = GatewayResultArgs::decode(&encode(&result["args"])).unwrap();
    let cancel_args = GatewayCancelArgs::decode(&encode(&cancel["args"])).unwrap();

    let wrong = encode(&json!({"request_id": "f".repeat(32)}));
    assert_eq!(
        GatewayResultObservation::decode_for(
            GatewayResultArgs::decode(&wrong).unwrap(),
            &original,
            &encode(&result["reply"])
        ),
        Err(ProtocolError::MismatchedReceipt)
    );
    assert_eq!(
        GatewayCancelObservation::decode_for(
            GatewayCancelArgs::decode(&wrong).unwrap(),
            &profiled,
            &encode(&cancel["reply"])
        ),
        Err(ProtocolError::MismatchedReceipt)
    );
    for (key, value) in [
        ("node", json!("gway-998")),
        ("request_id", json!("f".repeat(32))),
    ] {
        let mut worker = result["reply"].clone();
        worker[key] = value;
        assert_eq!(
            GatewayResultObservation::decode_for(result_args, &original, &encode(&worker)),
            Err(ProtocolError::MismatchedReceipt)
        );
        let mut cancelled = cancel["reply"].clone();
        cancelled[key] = worker[key].clone();
        assert_eq!(
            GatewayCancelObservation::decode_for(cancel_args, &profiled, &encode(&cancelled)),
            Err(ProtocolError::MismatchedReceipt)
        );
        let case = fixture("bare_dispatched");
        let mut bare = case["reply"].clone();
        bare[key] = worker[key].clone();
        assert_eq!(
            start(&case["args"], &bare),
            Err(ProtocolError::MismatchedReceipt)
        );
    }

    let mut page = result["reply"].clone();
    page["cursor"] = json!("2");
    assert_eq!(
        GatewayResultObservation::decode_for(result_args, &original, &encode(&page)),
        Err(ProtocolError::MismatchedReceipt)
    );

    for case in [profile_result, cancel] {
        let mut reply = case["reply"].clone();
        reply["runtime_seconds"] = json!(900);
        reply["memory_max_bytes"] = json!(1_073_741_824_u64);
        if case["tool"] == "node_result" {
            assert_eq!(
                GatewayResultObservation::decode_for(result_args, &profiled, &encode(&reply)),
                Err(ProtocolError::MismatchedReceipt)
            );
        } else {
            assert_eq!(
                GatewayCancelObservation::decode_for(cancel_args, &profiled, &encode(&reply)),
                Err(ProtocolError::MismatchedReceipt)
            );
        }
    }
}

#[test]
fn unexpected_fields_and_unavailable_cancel_are_not_valid_observations() {
    let bare = fixture("worker_readiness");
    let mut fabricated = bare["reply"].clone();
    fabricated["dispatched"] = json!(false);
    assert_eq!(
        start(&bare["args"], &fabricated),
        Err(ProtocolError::InvalidReceipt)
    );

    let unavailable = fixture("result_profile_unavailable");
    let original = binding(&unavailable);
    let result_args = GatewayResultArgs::decode(&encode(&unavailable["args"])).unwrap();
    let cancel_args = GatewayCancelArgs::decode(&encode(&unavailable["args"])).unwrap();
    let raw = encode(&unavailable["reply"]);
    assert_eq!(
        GatewayCancelObservation::decode_for(cancel_args, &original, &raw),
        Err(ProtocolError::InvalidReceipt)
    );
    for (field, value) in [
        ("profile", json!("standard")),
        ("result_available", json!(true)),
        ("reason", json!("unexpected rejection")),
    ] {
        let mut corrupted = unavailable["reply"].clone();
        corrupted[field] = value;
        assert_eq!(
            GatewayResultObservation::decode_for(result_args, &original, &encode(&corrupted)),
            Err(ProtocolError::InvalidReceipt)
        );
    }
    assert_eq!(
        GatewayResultObservation::decode_for(result_args, &original, b"{"),
        Err(ProtocolError::InvalidJson)
    );
}

#[test]
fn gateway_become_is_strict_boolean_and_old_receipts_cannot_confirm_elevation() {
    let args = |value: &str| {
        format!(
            r#"{{"node":"gway-999","request_id":"0123456789abcdef0123456789abcdef","command":"synthetic"{value}}}"#
        )
    };
    for extra in ["", r#","become":false"#] {
        let ordinary = GatewayExecArgs::decode(args(extra).as_bytes()).unwrap();
        assert!(!ordinary.become_requested());
        assert_eq!(ordinary.require_legacy_compatible(), Ok(()));
    }
    for extra in [
        r#","become":null"#,
        r#","become":1"#,
        r#","become":"true""#,
        r#","become":[] "#,
    ] {
        assert_eq!(
            GatewayExecArgs::decode(args(extra).as_bytes()),
            Err(ProtocolError::InvalidBecome)
        );
    }
    let elevated = GatewayExecArgs::decode(args(r#","become":true"#).as_bytes()).unwrap();
    assert!(elevated.become_requested());
    assert_eq!(
        elevated.require_legacy_compatible(),
        Err(ProtocolError::UnsupportedElevation)
    );
    assert!(matches!(
        GatewayStartReceipt::decode_for(&elevated, b"{}"),
        Err(ProtocolError::UnsupportedElevation)
    ));
    assert!(GatewayExecArgs::decode(args(r#","become":false,"become":true"#).as_bytes()).is_err());
}

#[test]
fn auto_receipt_enforces_the_same_effective_memory_floor_for_each_wire_version() {
    let high = json!({
        "node": NODE, "request_id": ID, "command": "synthetic",
        "profile": "auto", "min_runtime_seconds": 240, "min_memory_mib": 256,
    });
    let mut fits_v2 = high.clone();
    fits_v2["min_memory_mib"] = json!(128);

    for profile in [ExecutionProfile::Standard, ExecutionProfile::Extended] {
        let mut reply = json!({
            "node": NODE, "request_id": ID, "status": "dispatched",
            "profile": profile.wire_name(), "runtime_seconds": profile.runtime_seconds(),
            "profile_version": 2,
        });
        assert_eq!(start(&high, &reply), Err(ProtocolError::MismatchedReceipt));
        assert_eq!(
            start(&fits_v2, &reply).unwrap().binding().profile(),
            Some(ProfileBinding::new(
                profile,
                ProfileWireVersion::RuntimeOnly
            ))
        );

        reply["profile_version"] = json!(3);
        reply["memory_max_bytes"] = json!(profile.memory_bytes().get());
        assert_eq!(
            start(&high, &reply).unwrap().binding().profile(),
            Some(ProfileBinding::new(
                profile,
                ProfileWireVersion::RuntimeAndMemory
            ))
        );
    }
}
