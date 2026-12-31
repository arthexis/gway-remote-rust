use remote_protocol::{ManifestError, ProviderManifest, ProviderScope, ProviderTraceContext};
use serde_json::{Value, json};

fn manifest() -> Value {
    json!({
        "schema_version": 1,
        "source_id": "example",
        "transport": {
            "type": "stdio",
            "executable": "/opt/example/current/bin/provider",
            "argv": ["/opt/example/current/bin/provider", "--literal=$HOME; | quoted"],
            "executable_sha256": "a".repeat(64),
        },
        "tools": [{
            "name": "status",
            "description": "Provider state",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false},
            "outputSchema": {"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"]},
            "annotations": {"readOnlyHint":true,"destructiveHint":false}
        }]
    })
}

fn check(value: &Value) -> Result<ProviderManifest, ManifestError> {
    ProviderManifest::decode(&serde_json::to_vec(value).unwrap())
}

#[test]
fn valid_contract_has_canonical_names_exact_argv_and_scopes() {
    let mut value = manifest();
    value["tools"].as_array_mut().unwrap().insert(
        0,
        json!({
            "name":"write","description":"Write","inputSchema":{"type":"object"},
            "annotations": {"readOnlyHint":true,"destructiveHint":true}
        }),
    );
    let parsed = check(&value).unwrap();
    assert_eq!(
        parsed.namespaced_name("status").as_deref(),
        Some("example__status")
    );
    assert_eq!(parsed.namespaced_name("missing"), None);
    assert_eq!(parsed.transport().argv()[1], "--literal=$HOME; | quoted");
    assert_eq!(parsed.tools()[0].required_scope(), ProviderScope::Read);
    assert_eq!(parsed.tools()[1].required_scope(), ProviderScope::Execute);
    let canonical = parsed.canonical_json().unwrap();
    value["tools"].as_array_mut().unwrap().reverse();
    assert_eq!(check(&value).unwrap().canonical_json().unwrap(), canonical);
    assert_eq!(
        ProviderManifest::decode(&canonical)
            .unwrap()
            .canonical_json()
            .unwrap(),
        canonical
    );

    let mut omitted = manifest();
    omitted["tools"][0]
        .as_object_mut()
        .unwrap()
        .remove("annotations");
    assert_eq!(
        check(&omitted).unwrap().tools()[0].required_scope(),
        ProviderScope::Execute
    );
}

#[test]
fn refuses_unknown_duplicate_null_and_namespace_collisions() {
    assert_eq!(
        ProviderManifest::decode(br#"{"schema_version":1,"schema_version":1}"#).err(),
        Some(ManifestError::DuplicateKey)
    );
    let mut v = manifest();
    let nested = serde_json::to_string(&v).unwrap().replace(
        "\"type\":\"boolean\"",
        "\"type\":\"boolean\",\"type\":\"boolean\"",
    );
    assert_eq!(
        ProviderManifest::decode(nested.as_bytes()).err(),
        Some(ManifestError::DuplicateKey)
    );
    v["tools"][0]["annotations"]["readOnlyHint"] = Value::Null;
    assert_eq!(check(&v).err(), Some(ManifestError::Fields));
    let mut v = manifest();
    v["credential"] = json!("unused");
    assert_eq!(check(&v).err(), Some(ManifestError::Fields));
    let mut v = manifest();
    v["source_id"] = json!("alpha__beta");
    assert_eq!(check(&v).err(), Some(ManifestError::Name));
    let mut v = manifest();
    let duplicate = v["tools"][0].clone();
    v["tools"].as_array_mut().unwrap().push(duplicate);
    assert_eq!(check(&v).err(), Some(ManifestError::DuplicateTool));
}

#[test]
fn schema_rejects_remote_refs_and_unsupported_or_mistyped_keywords() {
    for schema in [
        json!({"type":"object","$ref":"https://example.invalid/schema.json"}),
        json!({"type":"object","properties":{"x":{"type":"object","$ref":"#/$defs/x"}}}),
        json!({"type":"array","items":{"type":"string"}}),
        json!({"type":"object","required":["missing"]}),
        json!({"type":"object","additionalProperties":{}}),
        json!({"type":"object","properties":{"x":{"type":"string","minLength":5,"maxLength":1}}}),
        json!({"type":"object","properties":{"x":{"type":"integer","pattern":"."}}}),
    ] {
        for key in ["inputSchema", "outputSchema"] {
            let mut v = manifest();
            v["tools"][0][key] = schema.clone();
            assert_eq!(check(&v).err(), Some(ManifestError::Schema), "{schema}");
        }
    }
}

#[test]
fn limits_and_platform_paths_fail_before_any_io() {
    assert_eq!(
        ProviderManifest::decode(&vec![b' '; 512 * 1024 + 1]).err(),
        Some(ManifestError::Size)
    );
    let nested = format!("{{\"x\":{}0{}}}", "[".repeat(33), "]".repeat(33));
    assert_eq!(
        ProviderManifest::decode(nested.as_bytes()).err(),
        Some(ManifestError::Depth)
    );
    let mut v = manifest();
    v["schema_version"] = json!(2);
    assert_eq!(check(&v).err(), Some(ManifestError::Version));
    for path in [
        "/opt/example/../provider",
        "/opt/example/releases/abcd/provider",
        "C:\\app\\NUL.exe",
        "C:\\app\\provider.exe:stream",
        "\\\\host\\app",
        "relative",
        "/opt//provider",
    ] {
        let mut v = manifest();
        v["transport"]["executable"] = json!(path);
        v["transport"]["argv"][0] = json!(path);
        assert_eq!(check(&v).err(), Some(ManifestError::Transport), "{path}");
    }
    let mut v = manifest();
    v["transport"]["argv"][0] = json!("/bin/other");
    assert_eq!(check(&v).err(), Some(ManifestError::Transport));
    let mut valid_windows = manifest();
    valid_windows["transport"]["executable"] = json!("C:\\Apps\\current\\provider.exe");
    valid_windows["transport"]["argv"][0] = json!("C:\\Apps\\current\\provider.exe");
    check(&valid_windows).unwrap();
}

#[test]
fn trace_context_is_bounded_and_separate_from_manifest() {
    let context =
        ProviderTraceContext::parse("00-0123456789abcdef0123456789abcdef-0123456789abcdef-01")
            .unwrap();
    assert_eq!(context.flags(), 1);
    assert_eq!(context.trace_id()[0], 1);
    assert_eq!(context.parent_id()[1], 0x23);
    for bad in [
        "01-0123456789abcdef0123456789abcdef-0123456789abcdef-01",
        "00-00000000000000000000000000000000-0123456789abcdef-01",
        "00-0123456789abcdef0123456789abcdef-0000000000000000-01",
        "00-0123456789abcdef0123456789abcdef-0123456789abcdeF-01",
    ] {
        assert_eq!(
            ProviderTraceContext::parse(bad).err(),
            Some(ManifestError::TraceContext)
        );
    }
    let mut v = manifest();
    v["traceparent"] = json!("untrusted");
    assert_eq!(check(&v).err(), Some(ManifestError::Fields));
}

#[test]
fn tool_suffix_preserves_the_legacy_local_name() {
    let mut value = manifest();
    value["tools"][0]["name"] = json!("status__detail_");
    let parsed = check(&value).unwrap();
    assert_eq!(
        parsed.namespaced_name("status__detail_").as_deref(),
        Some("example__status__detail_")
    );
}

#[test]
fn annotations_need_an_explicit_named_boolean_for_read_scope() {
    for (annotations, scope) in [
        (json!({}), ProviderScope::Execute),
        (json!({"destructiveHint": false}), ProviderScope::Execute),
        (json!({"readOnlyHint": false}), ProviderScope::Execute),
        (json!({"readOnlyHint": true}), ProviderScope::Read),
        (
            json!({"readOnlyHint": true, "destructiveHint": false}),
            ProviderScope::Read,
        ),
        (
            json!({"readOnlyHint": true, "destructiveHint": true}),
            ProviderScope::Execute,
        ),
    ] {
        let mut value = manifest();
        value["tools"][0]["annotations"] = annotations;
        assert_eq!(check(&value).unwrap().tools()[0].required_scope(), scope);
    }
    for annotations in [
        json!([]),
        json!([true, false, false, false]),
        json!("true"),
        json!(true),
        json!(null),
        json!({"readOnlyHint": true, "unknownHint": false}),
        json!({"readOnlyHint": "true"}),
        json!({"readOnlyHint": 1}),
        json!({"readOnlyHint": true, "destructiveHint": null}),
    ] {
        let mut value = manifest();
        value["tools"][0]["annotations"] = annotations;
        assert_eq!(check(&value).err(), Some(ManifestError::Fields));
    }
    let raw = serde_json::to_string(&manifest()).unwrap().replace(
        "\"readOnlyHint\":true",
        "\"readOnlyHint\":true,\"readOnlyHint\":false",
    );
    assert_eq!(
        ProviderManifest::decode(raw.as_bytes()).err(),
        Some(ManifestError::DuplicateKey)
    );
}

#[test]
fn rejects_positional_envelope_transport_tool_and_nested_schema_records() {
    assert_eq!(
        check(&json!([1, "example", null, {}, []])).err(),
        Some(ManifestError::Json)
    );
    let mut value = manifest();
    value["transport"] = json!(["stdio", "/bin/example", ["/bin/example"], "a".repeat(64)]);
    assert_eq!(check(&value).err(), Some(ManifestError::Transport));

    let mut value = manifest();
    value["tools"][0] = json!(["status", "Provider state", {"type": "object"}]);
    assert_eq!(check(&value).err(), Some(ManifestError::Fields));

    for schema in [
        json!(["object"]),
        json!({"type": "object", "properties": {"answer": ["string"]}}),
        json!({"type": "object", "properties": {"answers": {"type": "array", "items": ["string"]}}}),
    ] {
        for key in ["inputSchema", "outputSchema"] {
            let mut value = manifest();
            value["tools"][0][key] = schema.clone();
            assert_eq!(check(&value).err(), Some(ManifestError::Schema));
        }
    }
}

#[test]
fn schema_and_transport_types_require_exact_json_string_tags() {
    for tag in [
        json!({"object": null}),
        json!({"object": {}}),
        json!(["object"]),
        json!("Object"),
        json!(1),
        json!(null),
    ] {
        for key in ["inputSchema", "outputSchema"] {
            let mut value = manifest();
            value["tools"][0][key]["type"] = tag.clone();
            assert_eq!(check(&value).err(), Some(ManifestError::Schema));
        }
    }
    let mut value = manifest();
    value["tools"][0]["inputSchema"]["properties"] = json!({
        "items": {"type": "array", "items": {"type": {"string": null}}}
    });
    assert_eq!(check(&value).err(), Some(ManifestError::Schema));

    for tag in [json!({"stdio": null}), json!(["stdio"]), json!("STDIO")] {
        let mut value = manifest();
        value["transport"]["type"] = tag;
        assert_eq!(check(&value).err(), Some(ManifestError::Transport));
    }
}
