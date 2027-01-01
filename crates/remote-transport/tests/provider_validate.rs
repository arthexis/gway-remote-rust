use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Output, Stdio},
};

const CLI: &str = env!("CARGO_BIN_EXE_gway-remote");

fn invoke(payload: &str, flags: &[&str]) -> Output {
    let mut child = Command::new(CLI)
        .args(["provider", "validate"])
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn declaration(path: &str, checksum: &str) -> String {
    json!({
        "schema_version":1, "source_id":"example",
        "transport":{"type":"stdio","executable":path,"argv":[path],"executable_sha256":checksum},
        "tools":[{"name":"status","description":"Example status","inputSchema":{"type":"object"},
                  "annotations":{"readOnlyHint":true}}]
    })
    .to_string()
}

#[cfg(target_os = "linux")]
#[test]
fn provider_validate_checks_installed_bytes_without_running_provider() {
    use sha2::{Digest, Sha256};
    let artifact = "/usr/bin/false";
    let bytes = std::fs::read(artifact).unwrap();
    let output = invoke(
        &declaration(
            artifact,
            &remote_protocol::Sha256Digest::from_bytes(Sha256::digest(bytes).into()).to_string(),
        ),
        &["--manifest", "-", "-j", "-M"],
    );
    assert!(output.status.success(), "{:?}", output.stderr);
    assert!(output.stderr.is_empty());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["status"], "validated");
    assert_eq!(result["source_id"], "example");
    assert_eq!(result["read_tools"], 1);
    assert_eq!(result["changed"], false);
    assert_eq!(result["artifact_verified"], true);
    assert!(!String::from_utf8(output.stdout).unwrap().contains(artifact));
}

#[test]
fn provider_validate_refusals_are_bounded_and_keep_stdout_clean() {
    let secret = "/tmp/private-artifact-do-not-echo";
    let output = invoke(&declaration(secret, &"0".repeat(64)), &["-", "--json"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stderr.contains(secret));
    let diagnostic: Value = serde_json::from_str(&stderr).unwrap();
    if cfg!(target_os = "linux") {
        assert_eq!(diagnostic["code"], "provider_artifact_unverified");
    } else {
        assert_eq!(diagnostic["code"], "provider_artifact_platform");
    }
    let trace = Command::new(CLI)
        .args([
            "provider",
            "validate",
            "-",
            "--json",
            "--traceparent",
            "private-bad-trace",
        ])
        .output()
        .unwrap();
    assert!(!trace.status.success());
    assert!(trace.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&trace.stderr).contains("private-bad-trace"));
}

#[cfg(target_os = "linux")]
#[test]
fn provider_validate_file_preserves_input_and_refuses_wrong_digest() {
    use std::{fs, time::SystemTime};

    let suffix = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "gway-provider-manifest-{}-{suffix}.json",
        std::process::id()
    ));
    let payload = declaration("/usr/bin/false", &"0".repeat(64));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    file.write_all(payload.as_bytes()).unwrap();
    drop(file);
    let result = Command::new(CLI)
        .args(["provider", "validate"])
        .arg(&path)
        .arg("-j")
        .output();
    let retained = fs::read(&path);
    fs::remove_file(path).unwrap();
    assert_eq!(retained.unwrap(), payload.as_bytes());
    let result = result.unwrap();
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    let error: Value = serde_json::from_slice(&result.stderr).unwrap();
    assert_eq!(error["code"], "provider_artifact_unverified");
}

#[cfg(target_os = "linux")]
#[test]
fn provider_validate_refuses_positional_annotations_without_granting_read() {
    use remote_protocol::Sha256Digest;
    use sha2::{Digest, Sha256};

    let artifact = "/usr/bin/false";
    let bytes = std::fs::read(artifact).unwrap();
    let digest = Sha256Digest::from_bytes(Sha256::digest(bytes).into());
    let mut manifest: Value =
        serde_json::from_str(&declaration(artifact, &digest.to_string())).unwrap();
    manifest["tools"][0]["annotations"] = json!([true, false, false, false]);
    let output = invoke(&manifest.to_string(), &["-", "--json"]);
    assert!(
        !output.status.success(),
        "positional annotations were accepted: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(output.stdout.is_empty());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["code"], "provider_manifest_fields");
}

#[cfg(target_os = "linux")]
#[test]
fn provider_validate_rejects_serde_enum_object_for_schema_type() {
    use remote_protocol::Sha256Digest;
    use sha2::{Digest, Sha256};

    let artifact = "/usr/bin/false";
    let bytes = std::fs::read(artifact).unwrap();
    let digest = Sha256Digest::from_bytes(Sha256::digest(bytes).into());
    let mut manifest: Value =
        serde_json::from_str(&declaration(artifact, &digest.to_string())).unwrap();
    manifest["tools"][0]["inputSchema"]["type"] = json!({"object": null});
    let output = invoke(&manifest.to_string(), &["-", "--json"]);
    assert!(
        !output.status.success(),
        "schema type object was accepted: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(output.stdout.is_empty());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["code"], "provider_manifest_schema");
}
