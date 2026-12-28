use remote_protocol::{
    ActiveState, CancelObservation, JobState, LegacyRequest, NodeObservation, NodeReply,
    ProtocolError, ResultObservation, StartObservation, StartRejection, TerminalState,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/legacy_execution_receipts.jsonl");

fn fixtures() -> impl Iterator<Item = Value> {
    FIXTURES
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
}

fn fixture(name: &str) -> Value {
    fixtures().find(|case| case["name"] == name).unwrap()
}

fn original(case: &Value) -> LegacyRequest {
    LegacyRequest::decode(&serde_json::to_vec(&case["request"]).unwrap()).unwrap()
}

fn decode(request: &LegacyRequest, reply: &Value) -> Result<NodeReply, ProtocolError> {
    NodeReply::decode_for(request, &serde_json::to_vec(reply).unwrap())
}

#[test]
fn python_node_corpus_distinguishes_the_meaning_of_each_receipt() {
    for case in fixtures() {
        let request = original(&case);
        let reply = decode(&request, &case["reply"]).unwrap();
        let identity = reply.identity();
        assert_eq!(identity.node(), request.node());
        assert_eq!(identity.request_id(), request.request_id());
        assert_eq!(
            identity
                .profile()
                .map(|binding| binding.version().number().into()),
            case["reply"]["profile_version"].as_u64()
        );
        match (case["name"].as_str().unwrap(), reply.observation()) {
            (
                "accepted" | "profile_accepted",
                NodeObservation::Start(StartObservation::Accepted),
            )
            | (
                "capacity",
                NodeObservation::Start(StartObservation::Rejected(
                    StartRejection::CapacityExhausted,
                )),
            )
            | (
                "profile_capacity",
                NodeObservation::Start(StartObservation::Rejected(
                    StartRejection::CapacityOrAdmission,
                )),
            )
            | (
                "worker_readiness",
                NodeObservation::Start(StartObservation::UncertainWorkerReadiness),
            )
            | ("cancel_requested", NodeObservation::Cancel(CancelObservation::Requested))
            | (
                "cancel_terminal",
                NodeObservation::Cancel(CancelObservation::Terminal(TerminalState::Succeeded)),
            )
            | (
                "expired",
                NodeObservation::Result(ResultObservation::Expired {
                    state: TerminalState::Unknown,
                }),
            ) => {}
            (
                "active",
                NodeObservation::Result(ResultObservation::Active {
                    state: ActiveState::Running,
                    output,
                    started_at: Some(started),
                    progress: Some(progress),
                }),
            ) => {
                assert_eq!(output.stdout(), "café marker");
                assert_eq!(started.as_str(), "2026-01-02T03:04:05+00:00");
                assert_eq!(progress.resume_cursor.get(), 12);
                assert_eq!(progress.available_bytes.get(), 12);
                assert!(progress.cancel_requested);
            }
            (
                "succeeded",
                NodeObservation::Result(ResultObservation::Terminal {
                    state: TerminalState::Succeeded,
                    output,
                    exit_code: Some(0),
                    started_at: Some(_),
                    finished_at: Some(finished),
                }),
            ) => {
                assert_eq!(output.stdout(), "terminal marker");
                assert_eq!(finished.as_str(), "2026-01-02T03:04:06+00:00");
            }
            (
                "launch_failed",
                NodeObservation::Result(ResultObservation::Terminal {
                    state: TerminalState::Failed,
                    output,
                    exit_code: None,
                    started_at: None,
                    finished_at: Some(_),
                }),
            ) => assert_eq!(output.stderr(), "synthetic launch diagnostic"),
            (name, actual) => panic!("{name}: unexpected observation {actual:?}"),
        }
    }
}

#[test]
fn valid_looking_replies_cannot_change_node_request_or_negotiated_profile() {
    for case in fixtures() {
        let request = original(&case);
        for (key, wrong) in [
            ("node", json!("gway-998")),
            ("request_id", json!("f123456789abcdef0123456789abcdef")),
        ] {
            let mut reply = case["reply"].clone();
            reply[key] = wrong;
            assert_eq!(
                decode(&request, &reply),
                Err(ProtocolError::MismatchedReceipt),
                "{key}"
            );
        }

        if case["reply"]["profile_version"] == json!(2) {
            let mut other = case["reply"].clone();
            other["runtime_seconds"] = json!(900);
            assert_eq!(
                decode(&request, &other),
                Err(ProtocolError::MismatchedReceipt)
            );
        } else if case["reply"]["profile_version"] == json!(3) {
            let mut other = case["reply"].clone();
            other["runtime_seconds"] = json!(300);
            other["memory_max_bytes"] = json!(536_870_912);
            assert_eq!(
                decode(&request, &other),
                Err(ProtocolError::MismatchedReceipt)
            );
            other.as_object_mut().unwrap().remove("memory_max_bytes");
            assert!(decode(&request, &other).is_err());
        } else {
            let mut extra = case["reply"].clone();
            extra["runtime_seconds"] = json!(300);
            extra["profile_version"] = json!(2);
            assert_eq!(decode(&request, &extra), Err(ProtocolError::InvalidReceipt));
        }
    }
}

#[test]
fn status_and_fields_must_belong_to_the_requested_operation() {
    for (name, field, value, expected) in [
        (
            "accepted",
            "status",
            json!("dispatched"),
            ProtocolError::InvalidReceipt,
        ),
        (
            "worker_readiness",
            "failure_stage",
            json!("unknown-stage"),
            ProtocolError::InvalidReceipt,
        ),
        (
            "accepted",
            "reason",
            json!("capacity_exhausted"),
            ProtocolError::InvalidReceipt,
        ),
        (
            "profile_capacity",
            "reason",
            json!("capacity_exhausted"),
            ProtocolError::InvalidReceipt,
        ),
        (
            "cancel_requested",
            "status",
            json!("running"),
            ProtocolError::InvalidStatus,
        ),
        (
            "active",
            "status",
            json!("dispatched"),
            ProtocolError::InvalidStatus,
        ),
        (
            "active",
            "exit_code",
            json!(0),
            ProtocolError::InvalidReceipt,
        ),
        (
            "active",
            "finished_at",
            json!("2026-01-02T03:04:06Z"),
            ProtocolError::InvalidReceipt,
        ),
        (
            "succeeded",
            "exit_code",
            json!(12),
            ProtocolError::InvalidReceipt,
        ),
        (
            "succeeded",
            "exit_code",
            Value::Null,
            ProtocolError::InvalidReceipt,
        ),
        (
            "expired",
            "stdout",
            json!("unexpected tombstone text"),
            ProtocolError::InvalidReceipt,
        ),
        (
            "expired",
            "status",
            json!("running"),
            ProtocolError::InvalidReceipt,
        ),
    ] {
        let case = fixture(name);
        let mut reply = case["reply"].clone();
        reply[field] = value;
        assert_eq!(
            decode(&original(&case), &reply),
            Err(expected),
            "{name}: {field}"
        );
    }

    let case = fixture("active");
    let request = original(&case);
    let mut reply = case["reply"].clone();
    reply["progress"]["other"] = json!(true);
    assert_eq!(decode(&request, &reply), Err(ProtocolError::InvalidReceipt));
    let mut reply = case["reply"].clone();
    reply["progress"]["cancel_requested"] = json!(1);
    assert_eq!(decode(&request, &reply), Err(ProtocolError::InvalidReceipt));

    let unavailable = json!({
        "node": case["reply"]["node"], "request_id": case["reply"]["request_id"],
        "status": "uncertain", "result_available": false, "reason": "node_result_unavailable"
    });
    assert_eq!(
        decode(&request, &unavailable),
        Err(ProtocolError::InvalidStatus)
    );
}

#[test]
fn timestamps_and_result_cursors_preserve_only_supported_wire_forms() {
    let case = fixture("active");
    let request = original(&case);
    for invalid in [
        "2026-01-02T03:04:05",
        "2026-02-30T03:04:05Z",
        "2026-01-02T03:04:05+99:00",
    ] {
        let mut reply = case["reply"].clone();
        reply["started_at"] = json!(invalid);
        assert_eq!(
            decode(&request, &reply),
            Err(ProtocolError::InvalidTimestamp)
        );
    }
    for invalid in [json!("04"), json!("+4"), json!("1048577"), json!(4)] {
        let mut reply = case["reply"].clone();
        reply["cursor"] = invalid;
        assert!(decode(&request, &reply).is_err());
    }
    let mut reply = case["reply"].clone();
    reply["progress"]["resume_cursor"] = json!(1_048_577);
    assert_eq!(decode(&request, &reply), Err(ProtocolError::InvalidCursor));
    let mut reply = case["reply"].clone();
    let split_output = "é".repeat(8_192);
    reply["stdout"] = json!(split_output);
    reply["cursor"] = json!("16384");
    reply["progress"]["available_bytes"] = json!(16_385);
    reply["progress"]["resume_cursor"] = json!(16_384);
    let encoded = decode(&request, &reply).unwrap();
    let NodeObservation::Result(ResultObservation::Active { output, .. }) = encoded.observation()
    else {
        panic!("expected active result");
    };
    assert_eq!(output.next_cursor().unwrap().get(), 16_384);
    reply["stderr"] = json!("a");
    assert_eq!(decode(&request, &reply), Err(ProtocolError::InvalidOutput));
}

#[test]
fn reply_frames_reject_unknown_duplicate_and_oversize_top_level_fields() {
    let case = fixture("accepted");
    let request = original(&case);
    let mut reply = case["reply"].clone();
    reply["unrecognized"] = json!("synthetic noise");
    assert_eq!(decode(&request, &reply), Err(ProtocolError::InvalidReceipt));

    let body = serde_json::to_string(&case["reply"]).unwrap();
    let duplicate = format!(
        r#"{}, "\u0073tatus":"accepted"}}"#,
        body.strip_suffix('}').unwrap()
    );
    assert_eq!(
        NodeReply::decode_for(&request, duplicate.as_bytes()),
        Err(ProtocolError::DuplicateField)
    );

    let mut frame = body.into_bytes();
    frame.resize(131_072, b' ');
    assert!(NodeReply::decode_for(&request, &frame).is_ok());
    frame.push(b' ');
    assert_eq!(
        NodeReply::decode_for(&request, &frame),
        Err(ProtocolError::FrameTooLarge)
    );
    assert_eq!(
        NodeReply::decode_for(&request, b"{"),
        Err(ProtocolError::InvalidJson)
    );
}

#[test]
fn diagnostics_hide_both_output_streams_and_unrecognized_reply_text() {
    let case = fixture("launch_failed");
    let request = original(&case);
    let mut payload = case["reply"].clone();
    payload["stdout"] = json!("synthetic output marker");
    let reply = decode(&request, &payload).unwrap();
    let debug = format!("{reply:?}");
    assert!(!debug.contains("synthetic output marker"));
    assert!(!debug.contains("synthetic launch diagnostic"));
    payload["status"] = json!("synthetic status marker");
    let error = decode(&request, &payload).unwrap_err();
    assert_eq!(error, ProtocolError::InvalidStatus);
    assert!(!format!("{error:?} {error}").contains("synthetic status marker"));
}

#[test]
fn worker_transitions_include_queued_launch_failure_and_never_reopen_terminal_work() {
    let states = [
        "queued",
        "running",
        "succeeded",
        "failed",
        "cancelled",
        "timed_out",
        "unknown",
    ];
    for previous in states {
        for next in states {
            let allowed = matches!(
                (previous, next),
                (
                    "queued",
                    "running" | "failed" | "cancelled" | "timed_out" | "unknown"
                ) | (
                    "running",
                    "succeeded" | "failed" | "cancelled" | "timed_out" | "unknown"
                )
            );
            let previous_state: JobState = previous.parse().unwrap();
            let next_state: JobState = next.parse().unwrap();
            assert_eq!(
                previous_state.transition_to(next_state),
                if allowed {
                    Ok(next_state)
                } else {
                    Err(ProtocolError::InvalidTransition)
                },
                "{previous} to {next}"
            );
        }
    }
}
