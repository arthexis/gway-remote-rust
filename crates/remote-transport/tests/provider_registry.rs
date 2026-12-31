#![cfg(target_os = "linux")]
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

fn call(path: &Path, arguments: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_gway-remote"))
        .args(["provider", arguments[0], "--ledger"])
        .arg(path)
        .args(&arguments[1..])
        .arg("-j")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn report(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn explicit_cli_catalog_lifecycle_uses_verified_artifact_and_preserves_input_on_refusal() {
    use std::os::unix::fs::DirBuilderExt;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("gway-provider-cli-{}-{now}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let path = root.join("ledger.sqlite");
    assert_eq!(report(call(&path, &["init"], ""))["status"], "initialized");
    let before = fs::read(&path).unwrap();
    let refused = call(&path, &["register", "-", "--if-generation", "0"], "{}");
    assert!(!refused.status.success() && refused.stdout.is_empty());
    assert_eq!(fs::read(&path).unwrap(), before);

    let executable = "/usr/bin/false";
    let digest = remote_protocol::Sha256Digest::from_bytes(
        Sha256::digest(fs::read(executable).unwrap()).into(),
    );
    let manifest = json!({
        "schema_version":1, "source_id":"example",
        "transport":{"type":"stdio","executable":executable,"argv":[executable],"executable_sha256":digest},
        "tools":[{"name":"status","description":"Example","inputSchema":{"type":"object"}}]
    }).to_string();
    let guarded = call(
        &path,
        &["register", "-", "--if-generation", "0", "-M"],
        &manifest,
    );
    assert!(!guarded.status.success() && guarded.stdout.is_empty());
    assert_eq!(fs::read(&path).unwrap(), before);
    let args = ["register", "-", "--if-generation", "0"];
    assert_eq!(report(call(&path, &args, &manifest))["generation"], 1);
    let held = fs::read(&path).unwrap();
    assert_eq!(report(call(&path, &args, &manifest))["changed"], false);
    let catalog = report(call(&path, &["list", "-M"], ""));
    assert_eq!(catalog["providers"][0]["tools"][0]["name"], "status");
    assert!(!catalog.to_string().contains(executable));
    assert_eq!(fs::read(&path).unwrap(), held);
    assert_eq!(
        report(call(
            &path,
            &["unregister", "example", "--if-generation", "1"],
            ""
        ))["generation"],
        2
    );
    assert_eq!(
        report(call(&path, &["status", "example"], ""))["active"],
        false
    );
    assert_eq!(report(call(&path, &["list"], ""))["providers"], json!([]));
    fs::remove_dir_all(root).unwrap();
}
