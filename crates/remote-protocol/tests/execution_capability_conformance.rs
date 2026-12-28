use remote_protocol::{
    BudgetCandidate, BudgetRequest, CapabilityObservation, CapabilityReply, ExecutionProfile,
    GatewayExecArgs, LegacyRequest, ProtocolError,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/legacy_execution_capabilities.jsonl");
const REQUEST_ID: &str = "0123456789abcdef0123456789abcdef";

fn fixtures() -> impl Iterator<Item = Value> {
    FIXTURES
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
}

fn fixture(name: &str) -> Value {
    fixtures().find(|case| case["name"] == name).unwrap()
}

fn request(case: &Value) -> LegacyRequest {
    LegacyRequest::decode(&serde_json::to_vec(&case["request"]).unwrap()).unwrap()
}

fn capability(original: &LegacyRequest, payload: &Value) -> Result<CapabilityReply, ProtocolError> {
    CapabilityReply::decode_for(original, &serde_json::to_vec(payload).unwrap())
}

fn public_args() -> Value {
    json!({"node": "gway-999", "request_id": REQUEST_ID, "command": "  printf 'café'  "})
}

fn gateway(payload: &Value) -> Result<GatewayExecArgs, ProtocolError> {
    GatewayExecArgs::decode(&serde_json::to_vec(payload).unwrap())
}

#[test]
fn worker_capability_snapshots_keep_runtime_and_memory_offers_separate() {
    use ExecutionProfile::{Extended, Standard};
    for case in fixtures() {
        let original = request(&case);
        let reply = capability(&original, &case["reply"]).unwrap();
        assert_eq!(reply.node(), original.node());
        assert_eq!(reply.request_id(), original.request_id());

        let (slots, offered, memory_capacity) = match case["name"].as_str().unwrap() {
            "limits" => {
                assert_eq!(
                    reply.observation(),
                    &CapabilityObservation::Limits {
                        concurrent_jobs_per_node: 8
                    }
                );
                continue;
            }
            "no_delegation" => (3, vec![], Some(0)),
            "standard_full_slots" => (2, vec![(Standard, Some(536_870_912))], Some(536_870_912)),
            "runtime_only_offers" => (
                3,
                vec![(Standard, None), (Extended, None)],
                Some(536_870_912),
            ),
            "full_v3" => (
                4,
                vec![
                    (Standard, Some(536_870_912)),
                    (Extended, Some(1_073_741_824)),
                ],
                Some(1_207_959_552),
            ),
            "v2_projection" => (4, vec![(Standard, None), (Extended, None)], None),
            name => panic!("unexpected fixture {name}"),
        };
        let CapabilityObservation::RuntimeProfiles {
            concurrent_jobs_per_node,
            profiles,
            memory,
        } = reply.observation()
        else {
            panic!("expected runtime profile observation");
        };
        assert_eq!(*concurrent_jobs_per_node, slots);
        assert_eq!(
            profiles
                .iter()
                .map(|offer| (
                    offer.profile(),
                    offer.advertised_memory().map(|bytes| bytes.get())
                ))
                .collect::<Vec<_>>(),
            offered
        );
        for offer in profiles {
            assert_eq!(
                u64::from(offer.runtime_seconds()),
                case["reply"]["profiles"][offer.profile().wire_name()]
                    .as_u64()
                    .unwrap()
            );
        }
        assert_eq!(
            memory.as_ref().map(|value| value.memory_capacity.get()),
            memory_capacity
        );
        if let Some(memory) = memory {
            assert_eq!(memory.slot_capacity, slots);
            assert_eq!(
                (
                    memory.slot_costs.legacy,
                    memory.slot_costs.standard,
                    memory.slot_costs.extended
                ),
                (1, 2, 3)
            );
        }
    }
}

#[test]
fn capability_replies_are_bound_to_the_original_request_and_shape() {
    for case in fixtures() {
        let original = request(&case);
        for (key, wrong) in [
            ("node", json!("gway-998")),
            ("request_id", json!("1123456789abcdef0123456789abcdef")),
        ] {
            let mut wrong_identity = case["reply"].clone();
            wrong_identity[key] = wrong;
            assert_eq!(
                capability(&original, &wrong_identity),
                Err(ProtocolError::MismatchedReceipt)
            );
        }
    }

    let limits = fixture("limits");
    let profiles = fixture("full_v3");
    assert_eq!(
        capability(&request(&limits), &profiles["reply"]),
        Err(ProtocolError::InvalidCapabilities)
    );
    assert!(capability(&request(&profiles), &limits["reply"]).is_err());
    for invalid in [json!(0), json!(9), json!(true), json!(1.0)] {
        let mut reply = limits["reply"].clone();
        reply["concurrent_jobs_per_node"] = invalid;
        assert_eq!(
            capability(&request(&limits), &reply),
            Err(ProtocolError::InvalidCapabilities)
        );
    }
    let mut one_slot = limits["reply"].clone();
    one_slot["concurrent_jobs_per_node"] = json!(1);
    assert!(capability(&request(&limits), &one_slot).is_ok());
}

#[test]
fn partial_or_malformed_capability_extensions_are_rejected() {
    let case = fixture("full_v3");
    let original = request(&case);
    for field in [
        "memory_profile_version",
        "profile_slot_costs",
        "slot_capacity",
        "memory_capacity_bytes",
        "profile_memory_bytes",
    ] {
        let mut partial = case["reply"].clone();
        partial.as_object_mut().unwrap().remove(field).unwrap();
        assert!(capability(&original, &partial).is_err(), "missing {field}");
    }
    for (field, value) in [
        ("profile_version", json!(3)),
        ("memory_profile_version", json!(4)),
        ("profiles", json!({"standard": 900})),
        ("profiles", json!({"standard": 300, "other": 300})),
        ("slot_capacity", json!(3)),
        (
            "profile_slot_costs",
            json!({"default": 1, "standard": 3, "extended": 2}),
        ),
        ("memory_capacity_bytes", json!(2_147_483_649_u64)),
        ("memory_capacity_bytes", json!(536_870_911)),
        ("profile_memory_bytes", json!({"standard": 1_073_741_824})),
        ("profile_memory_bytes", json!({"ghost": 536_870_912})),
        ("allowed", json!(true)),
    ] {
        let mut wrong = case["reply"].clone();
        wrong[field] = value;
        assert!(capability(&original, &wrong).is_err(), "bad {field}");
    }
    let body = serde_json::to_string(&case["reply"]).unwrap();
    let duplicate = body.replace(r#""standard":300"#, r#""standard":900,"\u0073tandard":300"#);
    assert_ne!(duplicate, body);
    assert_eq!(
        CapabilityReply::decode_for(&original, duplicate.as_bytes()),
        Err(ProtocolError::DuplicateField)
    );
}

#[test]
fn wait_defaults_to_ten_but_only_ordinary_execution_can_wait_inline() {
    let frame = public_args();
    let ordinary = gateway(&frame).unwrap();
    assert_eq!(ordinary.node().as_str(), "gway-999");
    assert_eq!(ordinary.request_id().to_string(), REQUEST_ID);
    assert_eq!(ordinary.command().as_str(), "  printf 'café'  ");
    assert_eq!(ordinary.budget(), BudgetRequest::Legacy);
    assert_eq!(ordinary.wait().get(), 10);
    assert_eq!(ordinary.effective_inline_wait().get(), 10);

    for wait in [0, 1, 10] {
        let mut explicit_wait = frame.clone();
        explicit_wait["wait_seconds"] = json!(wait);
        let decoded = gateway(&explicit_wait).unwrap();
        assert_eq!(decoded.wait().get(), wait);
        assert_eq!(decoded.effective_inline_wait().get(), wait);
    }
    for invalid in [
        json!(-1),
        json!(11),
        json!(256),
        json!(true),
        json!("2"),
        json!(2.0),
        Value::Null,
    ] {
        let mut frame = frame.clone();
        frame["wait_seconds"] = invalid;
        assert_eq!(gateway(&frame), Err(ProtocolError::InvalidWait));
    }

    for (name, profile) in [
        ("standard", ExecutionProfile::Standard),
        ("extended", ExecutionProfile::Extended),
    ] {
        let mut frame = frame.clone();
        frame["profile"] = json!(name);
        let decoded = gateway(&frame).unwrap();
        assert_eq!(decoded.budget(), BudgetRequest::Explicit(profile));
        assert_eq!(decoded.wait().get(), 10);
        assert_eq!(decoded.effective_inline_wait().get(), 0);
    }
}

#[test]
fn automatic_candidates_match_legacy_minima_and_order_without_inline_polling() {
    use BudgetCandidate::{Legacy, Profile};
    use ExecutionProfile::{Extended, Standard};
    for (seconds, memory, expected) in [
        (1, 1, vec![Legacy]),
        (60, 128, vec![Legacy]),
        (61, 128, vec![Profile(Standard), Profile(Extended)]),
        (60, 129, vec![Profile(Standard), Profile(Extended)]),
        (300, 512, vec![Profile(Standard), Profile(Extended)]),
        (301, 512, vec![Profile(Extended)]),
        (300, 513, vec![Profile(Extended)]),
        (900, 1024, vec![Profile(Extended)]),
    ] {
        let mut frame = public_args();
        frame["profile"] = json!("auto");
        frame["min_runtime_seconds"] = json!(seconds);
        frame["min_memory_mib"] = json!(memory);
        let decoded = gateway(&frame).unwrap();
        let BudgetRequest::Auto(minima) = decoded.budget() else {
            panic!("expected automatic budget");
        };
        assert_eq!(
            (minima.runtime().get(), minima.memory().get()),
            (seconds, memory)
        );
        assert_eq!(minima.candidates(), expected);
        assert_eq!(decoded.effective_inline_wait().get(), 0);
    }

    for (seconds, memory) in [
        (json!(0), json!(128)),
        (json!(-1), json!(128)),
        (json!(60), json!(0)),
        (json!(901), json!(128)),
        (json!(60), json!(1025)),
        (json!(true), json!(128)),
        (json!(60), json!("128")),
    ] {
        let mut frame = public_args();
        frame["profile"] = json!("auto");
        frame["min_runtime_seconds"] = seconds;
        frame["min_memory_mib"] = memory;
        assert_eq!(gateway(&frame), Err(ProtocolError::InvalidBudget));
    }
}

#[test]
fn public_args_reject_internal_fields_noncanonical_identity_and_incomplete_budgets() {
    for key in ["node", "request_id", "command"] {
        let mut frame = public_args();
        frame.as_object_mut().unwrap().remove(key);
        assert_eq!(gateway(&frame), Err(ProtocolError::InvalidFields));
    }
    for key in [
        "principal",
        "operation",
        "runtime_seconds",
        "profile_version",
        "memory_max_bytes",
    ] {
        let mut frame = public_args();
        frame[key] = json!("caller input");
        assert_eq!(gateway(&frame), Err(ProtocolError::InvalidFields));
    }
    let mut bad_identity = public_args();
    bad_identity["request_id"] = json!(REQUEST_ID.to_uppercase());
    assert_eq!(gateway(&bad_identity), Err(ProtocolError::InvalidRequestId));

    for profile in [None, Some("standard"), Some("extended"), Some("auto")] {
        for field in ["min_runtime_seconds", "min_memory_mib"] {
            let mut frame = public_args();
            if let Some(value) = profile {
                frame["profile"] = json!(value);
            }
            frame[field] = json!(1);
            assert_eq!(gateway(&frame), Err(ProtocolError::InvalidBudget));
        }
    }
    for bad_profile in [
        json!("default"),
        json!("automatic"),
        json!("STANDARD"),
        Value::Null,
    ] {
        let mut frame = public_args();
        frame["profile"] = bad_profile;
        assert_eq!(gateway(&frame), Err(ProtocolError::InvalidProfile));
    }

    let frame = serde_json::to_string(&public_args()).unwrap();
    let duplicate = format!(
        r#"{}, "\u006eode":"gway-999"}}"#,
        frame.strip_suffix('}').unwrap()
    );
    assert_eq!(
        GatewayExecArgs::decode(duplicate.as_bytes()),
        Err(ProtocolError::DuplicateField)
    );
}

#[test]
fn runtime_offer_must_fit_the_weighted_slots_in_v2_and_v3() {
    for (profile, seconds, cost) in [("standard", 300, 2), ("extended", 900, 3)] {
        for name in ["v2_projection", "full_v3"] {
            let case = fixture(name);
            let original = request(&case);
            let mut reply = case["reply"].clone();
            reply["profiles"] = json!({(profile): seconds});
            if name == "full_v3" {
                reply["profile_memory_bytes"] = json!({});
            }
            for slots in [cost - 1, cost] {
                reply["concurrent_jobs_per_node"] = json!(slots);
                if name == "full_v3" {
                    reply["slot_capacity"] = json!(slots);
                }
                let decoded = capability(&original, &reply);
                if slots == cost {
                    let answer = decoded.unwrap();
                    let CapabilityObservation::RuntimeProfiles { profiles, .. } =
                        answer.observation()
                    else {
                        panic!("expected runtime profile offers");
                    };
                    assert_eq!(profiles.len(), 1);
                    assert_eq!(profiles[0].profile().wire_name(), profile);
                    assert_eq!(profiles[0].advertised_memory(), None);
                } else {
                    assert_eq!(
                        decoded,
                        Err(ProtocolError::InvalidCapabilities),
                        "{name}: {profile} with {slots} slots"
                    );
                }
            }
        }
    }
}

#[test]
fn advertised_memory_reserves_default_headroom_only_with_a_spare_slot() {
    let case = fixture("full_v3");
    let original = request(&case);
    for (profile, seconds, cost, memory) in [
        ("standard", 300, 2, 536_870_912_u64),
        ("extended", 900, 3, 1_073_741_824_u64),
    ] {
        for (slots, required_capacity) in [(cost, memory), (cost + 1, memory + 134_217_728)] {
            let mut reply = case["reply"].clone();
            reply["profiles"] = json!({(profile): seconds});
            reply["profile_memory_bytes"] = json!({(profile): memory});
            reply["slot_capacity"] = json!(slots);
            reply["concurrent_jobs_per_node"] = json!(slots);

            reply["memory_capacity_bytes"] = json!(required_capacity);
            let at_limit = capability(&original, &reply).unwrap();
            let CapabilityObservation::RuntimeProfiles { profiles, .. } = at_limit.observation()
            else {
                panic!("expected runtime profile offers");
            };
            assert_eq!(profiles[0].advertised_memory().unwrap().get(), memory);

            reply["memory_capacity_bytes"] = json!(required_capacity - 1);
            assert_eq!(
                capability(&original, &reply),
                Err(ProtocolError::InvalidCapabilities),
                "{profile}: {slots} slots and one byte below {required_capacity}"
            );

            reply["profile_memory_bytes"] = json!({});
            let runtime_only = capability(&original, &reply).unwrap();
            let CapabilityObservation::RuntimeProfiles { profiles, .. } =
                runtime_only.observation()
            else {
                panic!("expected runtime profile offers");
            };
            assert_eq!(profiles.len(), 1);
            assert_eq!(profiles[0].profile().wire_name(), profile);
            assert_eq!(profiles[0].advertised_memory(), None);
        }
    }
}
