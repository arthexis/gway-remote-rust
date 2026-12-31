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

    let mut revised: Value = serde_json::from_str(&manifest).unwrap();
    revised["revision"] = json!("b".repeat(40));
    let revised = revised.to_string();
    let args = ["register", "-", "--if-generation", "2"];
    let (left, right) = std::thread::scope(|scope| {
        let first = scope.spawn(|| call(&path, &args, &manifest));
        let other = scope.spawn(|| call(&path, &args, &revised));
        (first.join().unwrap(), other.join().unwrap())
    });
    assert_ne!(left.status.success(), right.status.success());
    assert_eq!(
        report(call(&path, &["status", "example"], ""))["generation"],
        3
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn explicit_cli_upgrades_a_fenced_native_output_image_and_retries_without_writes() {
    use remote_ledger::{WriterByteBudget, WriterSession};
    use std::num::{NonZeroU32, NonZeroU64};
    use std::os::unix::fs::DirBuilderExt;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "gway-provider-upgrade-{}-{now}",
        std::process::id()
    ));
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let path = root.join("ledger.sqlite");
    let backup = root.join("snapshot.sqlite");
    let writer = WriterSession::create_bounded(
        &path,
        NonZeroU32::new(4096).unwrap(),
        WriterByteBudget {
            admission_bytes: 16 * 1024 * 1024,
            database_bytes: 32 * 1024 * 1024,
            spare_bytes: NonZeroU64::new(64 * 1024 * 1024).unwrap(),
        },
    )
    .unwrap();
    let checkpoint = writer.continuity_checkpoint().unwrap();
    fs::copy(&path, &backup).unwrap();
    let ledger_id = checkpoint.ledger_id.to_string();
    let digest = checkpoint.image_sha256.to_string();
    let args = [
        "upgrade",
        "--backup",
        backup.to_str().unwrap(),
        "--source-schema",
        "11",
        "--ledger-id",
        &ledger_id,
        "--backup-sha256",
        &digest,
    ];
    let locked = call(&path, &args, "");
    assert!(!locked.status.success() && locked.stdout.is_empty());
    drop(writer);
    let original = fs::read(&backup).unwrap();
    let mut no_mutate = args.to_vec();
    no_mutate.push("-M");
    assert!(!call(&path, &no_mutate, "").status.success());
    assert_eq!(fs::read(&path).unwrap(), original);
    let result = report(call(&path, &args, ""));
    assert_eq!(result["schema"], 14);
    assert_eq!(result["changed"], true);
    let upgraded = fs::read(&path).unwrap();
    assert_eq!(report(call(&path, &args, ""))["changed"], false);
    assert_eq!(report(call(&path, &["list"], ""))["providers"], json!([]));
    assert_eq!(fs::read(&path).unwrap(), upgraded);
    assert_eq!(fs::read(&backup).unwrap(), original);
    fs::remove_dir_all(root).unwrap();
}
