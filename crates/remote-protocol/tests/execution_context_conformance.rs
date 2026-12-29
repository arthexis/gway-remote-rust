use remote_protocol::{ExecutionContext, GatewayExecArgs, GatewayStartReceipt, ProtocolError};
use serde_json::{Value, json};

const ID: &str = "0123456789abcdef0123456789abcdef";

fn args(options: Value) -> Result<GatewayExecArgs, ProtocolError> {
    let mut fields = json!({"node":"gway-999", "request_id":ID, "command":"synthetic"});
    for (key, value) in options.as_object().unwrap() {
        fields[key] = value.clone();
    }
    GatewayExecArgs::decode(&serde_json::to_vec(&fields).unwrap())
}

#[test]
fn cwd_field_and_env_overlay_preserve_exact_text_without_logging_it() {
    for cwd in [
        "/srv/espacio ñ",
        r"C:\fixture dir\..\work",
        "z:/fixture/work",
    ] {
        let options =
            args(json!({"cwd":cwd,"envs":{"Z_SECRET":"opaque value π\n","A_EMPTY":""}})).unwrap();
        let context = options.context();
        assert_eq!(context.cwd().unwrap().as_str(), cwd);
        assert_eq!(context.envs()["Z_SECRET"], "opaque value π\n");
        assert_eq!(context.envs()["A_EMPTY"], "");
        let stored = serde_json::to_vec(&context.canonical_value()).unwrap();
        assert_eq!(ExecutionContext::decode_private(&stored).unwrap(), *context);
        assert!(!format!("{options:?}").contains(cwd));
        assert!(!format!("{options:?}").contains("opaque value"));
        assert!(!format!("{options:?}").contains("Z_SECRET"));
    }

    let absent = args(json!({})).unwrap();
    let empty = args(json!({"envs":{}})).unwrap();
    assert_eq!(absent, empty);
    assert!(absent.context().is_empty());
    assert_eq!(empty.require_legacy_compatible(), Ok(()));
    let contextual = args(json!({"cwd":"/fixture"})).unwrap();
    assert_eq!(
        contextual.require_legacy_compatible(),
        Err(ProtocolError::UnsupportedExecutionContext)
    );
    assert!(matches!(
        GatewayStartReceipt::decode_for(&contextual, br#"{"node":"gway-999","request_id":"0123456789abcdef0123456789abcdef","status":"dispatched"}"#),
        Err(ProtocolError::UnsupportedExecutionContext)
    ));

    let raw = br#"{"envs":{"Z_VALUE":"value","A_VALUE":"x"},"cwd":"/fixture"}"#;
    let ordered = ExecutionContext::decode_private(raw).unwrap();
    assert_eq!(
        serde_json::to_string(&ordered.canonical_value()).unwrap(),
        r#"{"cwd":"/fixture","envs":{"A_VALUE":"x","Z_VALUE":"value"}}"#
    );
}

#[test]
fn strict_context_schema_rejects_null_relative_network_paths_and_invalid_envs() {
    for invalid in [
        json!(null),
        json!(true),
        json!(""),
        json!("relative/dir"),
        json!(r"C:relative"),
        json!(r"\relative"),
        json!(r"\\server\share"),
        json!(r"\\?\C:\dir"),
        json!(r"\\.\PhysicalDrive1"),
        json!("//server/share"),
        json!("/root\0hidden"),
    ] {
        assert_eq!(
            args(json!({"cwd": invalid})),
            Err(ProtocolError::InvalidWorkingDirectory),
            "{invalid}"
        );
    }

    for invalid in [
        json!(null),
        json!([]),
        json!({"FOO":false}),
        json!({"FOO":null}),
        json!({"FOO":"a\0b"}),
        json!({"":"value"}),
        json!({"2KEY":"value"}),
        json!({"A-B":"value"}),
        json!({"NAÏVE":"value"}),
        json!({"Path":"a","PATH":"b"}),
    ] {
        assert_eq!(
            args(json!({"envs": invalid})),
            Err(ProtocolError::InvalidEnvironment),
            "{invalid}"
        );
    }
    assert_eq!(
        args(json!({"pwd":"/fixture"})),
        Err(ProtocolError::InvalidFields)
    );
    let duplicate = br#"{"node":"gway-999","request_id":"0123456789abcdef0123456789abcdef","command":"synthetic","envs":{"KEY":"a","\u004bEY":"b"}}"#;
    assert_eq!(
        GatewayExecArgs::decode(duplicate),
        Err(ProtocolError::DuplicateField)
    );
    assert_eq!(
        ExecutionContext::decode_private(br#"{"cwd":"/fixture","cwd":"/other"}"#),
        Err(ProtocolError::DuplicateField)
    );
}

#[test]
fn execution_context_limits_use_utf8_count_and_encoded_json_size() {
    let at_limit = format!("/{}", "a".repeat(1023));
    assert!(args(json!({"cwd": at_limit})).is_ok());
    assert_eq!(
        args(json!({"cwd":format!("/{at_limit}")})),
        Err(ProtocolError::InvalidWorkingDirectory)
    );

    let envs = |n| {
        (0..n)
            .map(|i| (format!("ENV_{i}"), json!("")))
            .collect::<serde_json::Map<_, _>>()
    };
    let at_count = envs(32);
    assert!(args(json!({"envs":at_count})).is_ok());
    assert_eq!(
        args(json!({"envs": envs(33)})),
        Err(ProtocolError::InvalidEnvironment)
    );

    assert!(args(json!({"envs": {"VALUE":"é".repeat(2048)}})).is_ok());
    assert_eq!(
        args(json!({"envs":{"VALUE":"é".repeat(2049)}})),
        Err(ProtocolError::InvalidEnvironment)
    );
    assert_eq!(
        args(json!({"envs":{"VALUE":"\"".repeat(4096)}})),
        Err(ProtocolError::InvalidEnvironment)
    );
    let name = |size| "K".repeat(size);
    assert!(args(json!({"envs":{(name(128)):""}})).is_ok());
    assert_eq!(
        args(json!({"envs":{(name(129)):""}})),
        Err(ProtocolError::InvalidEnvironment)
    );
}

#[test]
fn mixed_unc_device_prefixes_and_posix_backslashes_are_rejected() {
    for path in [
        r"/\server\share\repo",
        r"/\?\C:\repo",
        r"/\.\C:\repo",
        r"\/server/share/repo",
        r"/fixture/dir\literal",
    ] {
        let options = json!({"cwd":path});
        assert_eq!(
            args(options.clone()),
            Err(ProtocolError::InvalidWorkingDirectory),
            "{path}"
        );
        assert_eq!(
            ExecutionContext::decode_private(&serde_json::to_vec(&options).unwrap()),
            Err(ProtocolError::InvalidWorkingDirectory),
            "{path}"
        );
    }
}

#[test]
fn cwd_classifies_absolute_paths_and_preserves_their_exact_spelling() {
    use remote_protocol::WorkingDirectoryStyle::{Posix, WindowsDrive};
    for (path, style) in [
        ("/", Posix),
        ("/fixture/./dir/../leaf", Posix),
        (r"D:\", WindowsDrive),
        (r"c:/fixture\mixed/../leaf", WindowsDrive),
        (r"C:\fixture/mixed\leaf", WindowsDrive),
    ] {
        let parsed = args(json!({"cwd":path})).unwrap();
        let cwd = parsed.context().cwd().unwrap();
        assert_eq!(cwd.style(), style);
        assert_eq!(cwd.as_str().as_bytes(), path.as_bytes());
        let stored = serde_json::to_vec(&parsed.context().canonical_value()).unwrap();
        assert_eq!(
            ExecutionContext::decode_private(&stored).unwrap().cwd(),
            Some(cwd)
        );
        assert_eq!(
            parsed.require_legacy_compatible(),
            Err(ProtocolError::UnsupportedExecutionContext)
        );
    }
}
