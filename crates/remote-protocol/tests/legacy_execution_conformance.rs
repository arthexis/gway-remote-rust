use remote_protocol::{
    CommitSha, ExecutionProfile, LegacyCursor, LegacyOperation, LegacyRequest, Mebibytes, NodeId,
    ProfileBinding, ProfileWireVersion, ProtocolError, RequestId, Seconds, Sha256Digest,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/legacy_exec_requests.jsonl");
const REQUEST_ID: &str = "0123456789abcdef0123456789abcdef";

fn request(operation: &str) -> Value {
    json!({"operation": operation, "node": "gway-999", "request_id": REQUEST_ID})
}

fn decode(value: &Value) -> Result<LegacyRequest, ProtocolError> {
    LegacyRequest::decode(&serde_json::to_vec(value).unwrap())
}

#[test]
fn legacy_receiver_fixtures_round_trip_without_wire_changes() {
    for line in FIXTURES.lines() {
        let expected: Value = serde_json::from_str(line).unwrap();
        let decoded = LegacyRequest::decode(line.as_bytes()).unwrap();
        assert_eq!(decoded.request_id().to_string(), REQUEST_ID);
        assert_eq!(decoded.node().as_str(), "gway-999");
        assert_eq!(
            decoded.operation().name(),
            expected["operation"].as_str().unwrap()
        );
        let actual: Value = serde_json::from_slice(&decoded.encode().unwrap()).unwrap();
        assert_eq!(actual, expected);

        let binding = match decoded.operation() {
            LegacyOperation::SubmitProfile { binding, .. }
            | LegacyOperation::ResultProfile { binding, .. }
            | LegacyOperation::CancelProfile { binding } => binding,
            _ => continue,
        };
        assert_eq!(
            u64::from(binding.runtime_seconds()),
            expected["runtime_seconds"].as_u64().unwrap()
        );
        assert_eq!(
            binding.memory_bytes().get(),
            expected["memory_max_bytes"].as_u64().unwrap_or(134_217_728)
        );
    }
}

#[test]
fn each_operation_rejects_every_missing_field_and_unknown_fields() {
    for line in FIXTURES.lines() {
        let original: Value = serde_json::from_str(line).unwrap();
        for field in original
            .as_object()
            .unwrap()
            .keys()
            .filter(|key| *key != "operation")
        {
            let mut candidate = original.clone();
            candidate.as_object_mut().unwrap().remove(field);
            assert_eq!(
                decode(&candidate),
                Err(ProtocolError::InvalidFields),
                "{field}"
            );
        }

        let mut extra = original;
        extra["unrecognized"] = json!(true);
        assert_eq!(decode(&extra), Err(ProtocolError::InvalidFields));
    }
}

#[test]
fn identifiers_preserve_bytes_without_normalizing_invalid_inputs() {
    let request_id: RequestId = REQUEST_ID.parse().unwrap();
    assert_eq!(
        request_id.as_bytes(),
        &0x0123_4567_89ab_cdef_0123_4567_89ab_cdef_u128.to_be_bytes()
    );
    assert_eq!(serde_json::to_value(request_id).unwrap(), json!(REQUEST_ID));
    assert_eq!(
        serde_json::from_value::<RequestId>(json!(REQUEST_ID)).unwrap(),
        request_id
    );
    for invalid in [
        "0".repeat(31),
        "0".repeat(33),
        REQUEST_ID.to_uppercase(),
        format!("z{}", &REQUEST_ID[1..]),
        format!(" {REQUEST_ID}"),
        format!("é{}", &REQUEST_ID[2..]),
    ] {
        assert_eq!(
            invalid.parse::<RequestId>(),
            Err(ProtocolError::InvalidRequestId)
        );
        let mut frame = request("cancel");
        frame["request_id"] = json!(invalid);
        assert_eq!(decode(&frame), Err(ProtocolError::InvalidRequestId));
    }

    let sha_text = "89abcdef01234567".repeat(2) + "89abcdef";
    let digest_text = "0123456789abcdef".repeat(4);
    let sha: CommitSha = serde_json::from_value(json!(sha_text)).unwrap();
    let digest: Sha256Digest = serde_json::from_value(json!(digest_text)).unwrap();
    assert_eq!(sha.as_bytes()[..4], [0x89, 0xab, 0xcd, 0xef]);
    assert_eq!(digest.as_bytes()[..4], [0x01, 0x23, 0x45, 0x67]);
    assert_eq!(serde_json::to_value(sha).unwrap(), json!(sha_text));
    assert_eq!(serde_json::to_value(digest).unwrap(), json!(digest_text));
    for invalid in [
        sha_text.to_uppercase(),
        sha_text[..39].to_owned(),
        format!("{sha_text}0"),
        digest_text.clone(),
    ] {
        assert_eq!(
            invalid.parse::<CommitSha>(),
            Err(ProtocolError::InvalidCommitSha)
        );
    }
    for invalid in [
        digest_text.to_uppercase(),
        digest_text[..63].to_owned(),
        format!("{digest_text}0"),
        sha_text,
    ] {
        assert_eq!(
            invalid.parse::<Sha256Digest>(),
            Err(ProtocolError::InvalidDigest)
        );
    }
}

#[test]
fn syntactic_node_names_are_preserved_even_outside_legacy_admission() {
    for name in [
        "gway-999",
        "gway-12345",
        "ocpp-abb-1",
        "gway-1",
        "synthetic-host",
    ] {
        let mut frame = request("limits");
        frame["node"] = json!(name);
        assert_eq!(decode(&frame).unwrap().node().as_str(), name);
    }
    for invalid in [
        "",
        "-leading",
        "trailing-",
        "GWAY-999",
        "gway_999",
        "test.local",
        "café",
    ] {
        assert_eq!(invalid.parse::<NodeId>(), Err(ProtocolError::InvalidNodeId));
    }
    assert!("x".repeat(63).parse::<NodeId>().is_ok());
    assert_eq!(
        "x".repeat(64).parse::<NodeId>(),
        Err(ProtocolError::InvalidNodeId)
    );
}

#[test]
fn cursor_requires_a_wire_integer_in_the_legacy_worker_range() {
    for line in FIXTURES.lines() {
        let mut frame: Value = serde_json::from_str(line).unwrap();
        if frame.get("cursor").is_none() {
            continue;
        }
        for offset in [0, 1_048_576] {
            frame["cursor"] = json!(offset);
            let decoded = decode(&frame).unwrap();
            let actual = match decoded.operation() {
                LegacyOperation::Result { cursor }
                | LegacyOperation::ResultProfile { cursor, .. } => cursor.get(),
                other => panic!("unexpected operation: {other:?}"),
            };
            assert_eq!(actual, offset);
        }
        for invalid in [
            json!(-1),
            json!(true),
            json!(null),
            json!("1"),
            json!(1.0),
            json!(1_048_577),
            json!(u64::MAX),
            json!(1e30),
        ] {
            frame["cursor"] = invalid;
            assert_eq!(decode(&frame), Err(ProtocolError::InvalidCursor));
        }
        frame["cursor"] = serde_json::from_str("18446744073709551616").unwrap();
        assert_eq!(decode(&frame), Err(ProtocolError::InvalidCursor));
    }
}

#[test]
fn profiles_reject_nonnegotiated_versions_budgets_and_crossed_bindings() {
    for line in FIXTURES.lines() {
        let mut frame: Value = serde_json::from_str(line).unwrap();
        if frame["profile_version"] == json!(2) {
            frame["memory_max_bytes"] = json!(134_217_728);
            assert_eq!(decode(&frame), Err(ProtocolError::InvalidFields));
            frame.as_object_mut().unwrap().remove("memory_max_bytes");
            for invalid_version in [json!(1), json!(4), json!(true), json!("2"), json!(2.0)] {
                frame["profile_version"] = invalid_version;
                assert_eq!(decode(&frame), Err(ProtocolError::InvalidProfile));
            }
        } else if frame["profile_version"] == json!(3) {
            let wrong = if frame["runtime_seconds"] == json!(300) {
                1_073_741_824
            } else {
                536_870_912
            };
            for invalid_memory in [
                json!(wrong),
                json!(0),
                json!(134_217_728),
                json!("536870912"),
            ] {
                frame["memory_max_bytes"] = invalid_memory;
                assert_eq!(decode(&frame), Err(ProtocolError::InvalidProfile));
            }
        }
    }
    for invalid_runtime in [
        json!(60),
        json!(301),
        json!(-300),
        json!("300"),
        json!(300.0),
    ] {
        let mut frame = request("cancel_profile");
        frame["profile_version"] = json!(2);
        frame["runtime_seconds"] = invalid_runtime;
        assert_eq!(decode(&frame), Err(ProtocolError::InvalidProfile));
    }
    let mut crossed = request("submit_profile");
    crossed["profile_version"] = json!(2);
    crossed["runtime_seconds"] = json!(300);
    crossed["profile"] = json!("extended");
    crossed["command"] = json!("printf ok");
    assert_eq!(decode(&crossed), Err(ProtocolError::InvalidProfile));
}

#[test]
fn typed_units_and_profile_constructors_preserve_their_invariants() {
    assert_eq!(Seconds::new(0), Err(ProtocolError::InvalidBudget));
    assert_eq!(Mebibytes::new(0), Err(ProtocolError::InvalidBudget));
    assert_eq!(
        Mebibytes::new(u32::MAX).unwrap().bytes().get(),
        4_503_599_626_321_920
    );
    for (profile, seconds, memory) in [
        (ExecutionProfile::Standard, 300, 536_870_912),
        (ExecutionProfile::Extended, 900, 1_073_741_824),
    ] {
        let v2 = ProfileBinding::new(profile, ProfileWireVersion::RuntimeOnly);
        let v3 = ProfileBinding::new(profile, ProfileWireVersion::RuntimeAndMemory);
        assert_eq!(ProfileBinding::from_wire(seconds, 2, None), Ok(v2));
        assert_eq!(ProfileBinding::from_wire(seconds, 3, Some(memory)), Ok(v3));
        assert_eq!(v2.memory_bytes().get(), 134_217_728);
        assert_eq!(v3.memory_bytes().get(), memory);
    }
}

#[test]
fn command_limits_count_decoded_utf8_and_diagnostics_redact_command() {
    let mut frame = request("submit");
    let max_command = format!(" synthetic-marker {}", "é".repeat(2_039));
    assert_eq!(max_command.len(), 4_096);
    frame["command"] = json!(max_command);
    let parsed = decode(&frame).unwrap();
    let LegacyOperation::Submit { command } = parsed.operation() else {
        panic!("expected submit");
    };
    assert_eq!(command.as_str(), max_command);
    assert!(!format!("{parsed:?} {command:?}").contains("synthetic-marker"));

    for invalid in [
        format!("{max_command}x"),
        " \u{1f}\u{a0}".to_owned(),
        "synthetic-marker\0".to_owned(),
    ] {
        frame["command"] = json!(invalid);
        let error = decode(&frame).unwrap_err();
        assert_eq!(error.code(), "invalid_command");
        assert!(!format!("{error:?} {error}").contains("synthetic-marker"));
    }
}

#[test]
fn frames_reject_duplicate_decoded_keys_malformed_input_and_oversize() {
    let body = serde_json::to_string(&request("cancel")).unwrap();
    for duplicate in [
        r#""operation":"limits""#,
        r#""\u006eode":"gway-123""#,
        r#""request_id":null"#,
    ] {
        let bytes = format!("{},{duplicate}}}", body.strip_suffix('}').unwrap());
        assert_eq!(
            LegacyRequest::decode(bytes.as_bytes()),
            Err(ProtocolError::DuplicateField)
        );
    }
    let trailing = format!("{body}{body}");
    for malformed in [
        b"[".as_slice(),
        b"null",
        b"\xff",
        b"{}",
        trailing.as_bytes(),
    ] {
        let expected = if malformed == b"{}" {
            ProtocolError::InvalidOperation
        } else {
            ProtocolError::InvalidJson
        };
        assert_eq!(LegacyRequest::decode(malformed), Err(expected));
    }
    assert_eq!(
        decode(&request("future_operation")),
        Err(ProtocolError::UnsupportedOperation)
    );

    let mut padded = body.into_bytes();
    padded.resize(65_536, b' ');
    assert!(LegacyRequest::decode(&padded).is_ok());
    padded.push(b' ');
    assert_eq!(
        LegacyRequest::decode(&padded),
        Err(ProtocolError::FrameTooLarge)
    );
}

#[test]
fn cursor_constructor_enforces_the_legacy_worker_limit() {
    assert_eq!(LegacyCursor::new(0).unwrap().get(), 0);
    assert_eq!(LegacyCursor::new(1_048_576).unwrap().get(), 1_048_576);
    for invalid in [1_048_577, u64::MAX] {
        assert_eq!(
            LegacyCursor::new(invalid),
            Err(ProtocolError::InvalidCursor)
        );
    }
}

#[test]
fn codec_accepts_utf8_without_a_bom_and_rejects_noncanonical_encodings() {
    let body = FIXTURES.lines().next().unwrap();
    assert!(LegacyRequest::decode(body.as_bytes()).is_ok());

    let utf8_bom = [b"\xEF\xBB\xBF", body.as_bytes()].concat();
    let utf16 = body.encode_utf16().flat_map(u16::to_le_bytes);
    let utf16_bom: Vec<u8> = [0xFF, 0xFE].into_iter().chain(utf16).collect();
    let utf32 = body.chars().map(u32::from).flat_map(u32::to_be_bytes);
    let utf32_bom: Vec<u8> = [0x00, 0x00, 0xFE, 0xFF].into_iter().chain(utf32).collect();

    for (encoding, frame) in [
        ("UTF-8 with BOM", utf8_bom),
        ("UTF-16LE with BOM", utf16_bom),
        ("UTF-32BE with BOM", utf32_bom),
    ] {
        assert_eq!(
            LegacyRequest::decode(&frame),
            Err(ProtocolError::InvalidJson),
            "{encoding}"
        );
    }
}
