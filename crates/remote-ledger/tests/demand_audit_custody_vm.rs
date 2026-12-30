//! Disposable hosted Linux acceptance. All source and owner evidence is synthetic.
#![cfg(target_os = "linux")]

use remote_protocol::Sha256Digest;
use rusqlite::{
    Connection, OpenFlags,
    backup::{Backup, StepResult},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const AUDITOR: &str = "43172";
const LIMIT: u64 = 128 * 1024;
const ROWS: u32 = 300;
const PRIVATE: &str = "synthetic-private-argument";

struct Lab {
    root: PathBuf,
    mounted: bool,
    artifact_mounted: bool,
}

impl Drop for Lab {
    fn drop(&mut self) {
        if self.artifact_mounted {
            let _ = Command::new("umount")
                .arg(self.root.join("artifact"))
                .status();
        }
        if self.mounted {
            let _ = Command::new("umount").arg(self.root.join("input")).status();
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn checked(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn directory(path: &Path, mode: u32) {
    fs::DirBuilder::new().mode(mode).create(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn owner(path: &Path) {
    checked(
        Command::new("chown")
            .arg(format!("{AUDITOR}:{AUDITOR}"))
            .arg(path),
    );
}

fn digest(bytes: &[u8]) -> Sha256Digest {
    Sha256Digest::from_bytes(Sha256::digest(bytes).into())
}

fn unprivileged() -> Command {
    let mut c = Command::new("setpriv");
    c.args([
        "--reuid",
        AUDITOR,
        "--regid",
        AUDITOR,
        "--clear-groups",
        "--no-new-privs",
    ]);
    c
}

/// Launcher uses a fixed executable and accepts one grant argument. No
/// operator data is interpreted by a shell.
fn launch(binary: &Path, grant: &Path, max_file: u64) -> Output {
    Command::new("timeout")
        .args([
            "--kill-after=2s",
            "25s",
            "prlimit",
            "--cpu=12:12",
            "--as=536870912:536870912",
            "--nofile=64:64",
            "--core=0:0",
        ])
        .arg(format!("--fsize={max_file}:{max_file}"))
        .args([
            "--",
            "setpriv",
            "--reuid",
            AUDITOR,
            "--regid",
            AUDITOR,
            "--clear-groups",
            "--no-new-privs",
            "--",
        ])
        .arg(binary)
        .arg("--approved-job")
        .arg(grant)
        .output()
        .unwrap()
}

fn failed(output: Output) {
    assert!(
        !output.status.success(),
        "negative control unexpectedly succeeded"
    );
    assert!(output.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.stderr).contains(PRIVATE));
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("/run/gw-audit-vm-"),
        "the fixture launcher failed before the application's redacted response: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn snapshot(live: &Path, image: &Path) {
    let mut writer = Connection::open(live).unwrap();
    let mode: String = writer
        .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    writer
        .execute_batch(
            "PRAGMA wal_autocheckpoint=0; CREATE TABLE requests(
        created_at TEXT, state TEXT, command TEXT);",
        )
        .unwrap();
    let query = "INSERT INTO requests VALUES('2026-12-28T00:00:00Z','succeeded',?1)";
    let writes = writer.transaction().unwrap();
    for _ in 0..ROWS {
        writes
            .execute(query, [format!("git '{PRIVATE}' && gh status")])
            .unwrap();
    }
    writes.commit().unwrap();
    assert!(
        fs::metadata(live.with_extension("sqlite-wal"))
            .unwrap()
            .len()
            > 32
    );
    let read = Connection::open_with_flags(live, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    read.execute_batch("BEGIN").unwrap();
    assert_eq!(
        read.query_row("SELECT count(*) FROM requests", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        ROWS
    );
    let mut output = Connection::open(image).unwrap();
    {
        let backup = Backup::new(&read, &mut output).unwrap();
        assert!(matches!(backup.step(1).unwrap(), StepResult::More));
        std::thread::spawn(move || writer.execute(query, ["cat concurrent-secret"]).unwrap())
            .join()
            .unwrap();
        backup
            .run_to_completion(5, Duration::from_millis(1), None)
            .unwrap();
    }
    assert_eq!(
        read.query_row("SELECT count(*) FROM requests", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        ROWS
    );
    read.execute_batch("ROLLBACK").unwrap();
    let mode: String = output
        .query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    assert_eq!(
        output
            .query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    assert_eq!(
        output
            .query_row("SELECT count(*) FROM requests", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        ROWS
    );
    assert_eq!(
        read.query_row("SELECT count(*) FROM requests", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        ROWS + 1
    );
    drop(output);
    for ext in ["sqlite-wal", "sqlite-shm", "sqlite-journal"] {
        assert!(!image.with_extension(ext).exists());
    }
}

fn write_grant(base: &Value, file: &Path) {
    fs::write(file, serde_json::to_vec(base).unwrap()).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o444)).unwrap();
}

#[test]
#[ignore = "requires a disposable hosted VM, root, and mount/network namespaces"]
fn demand_audit_custody_vm_positive_and_negative() {
    assert_eq!(
        env::var("RUNNER_ENVIRONMENT").as_deref(),
        Ok("github-hosted")
    );
    assert_eq!(env::var("CI").as_deref(), Ok("true"));
    assert!(rustix::process::geteuid().is_root());
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = PathBuf::from(format!("/run/gw-audit-vm-{}-{stamp}", std::process::id()));
    directory(&root, 0o755);
    let mut lab = Lab {
        root: root.clone(),
        mounted: false,
        artifact_mounted: false,
    };
    let vault = root.join("vault");
    let backing = vault.join("sealed");
    let input = root.join("input");
    let output = root.join("report");
    let limited = root.join("limited");
    let substitute = root.join("writable");
    directory(&vault, 0o700);
    for dir in [&backing, &input, &output, &limited, &substitute] {
        directory(dir, 0o700);
        owner(dir);
    }
    let image = backing.join("requests.sqlite");
    let live = vault.join("live.sqlite");
    snapshot(&live, &image);
    let image_bytes = fs::read(&image).unwrap();
    let unrelated = vault.join("different-backup.sqlite");
    fs::copy(&image, &unrelated).unwrap();
    owner(&image);
    fs::set_permissions(&image, fs::Permissions::from_mode(0o400)).unwrap();
    let live_view = input.join("requests.sqlite");
    fs::copy(&image, substitute.join("requests.sqlite")).unwrap();
    owner(&substitute.join("requests.sqlite"));
    checked(
        Command::new("mount")
            .arg("--bind")
            .arg(&backing)
            .arg(&input),
    );
    lab.mounted = true;
    checked(
        Command::new("mount")
            .args(["-o", "remount,bind,ro,nosuid,nodev,noexec"])
            .arg(&input),
    );
    checked(unprivileged().arg("test").arg("-r").arg(&live_view));
    for hidden in [&image, &live, &unrelated] {
        assert!(
            !unprivileged()
                .arg("test")
                .arg("-r")
                .arg(hidden)
                .status()
                .unwrap()
                .success()
        );
    }
    assert!(
        !unprivileged()
            .arg("touch")
            .arg(input.join("unwanted"))
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !unprivileged()
            .arg("ls")
            .arg(&vault)
            .output()
            .unwrap()
            .status
            .success()
    );

    let artifact_dir = root.join("artifact");
    directory(&artifact_dir, 0o755);
    let binary = artifact_dir.join("approved-auditor");
    fs::copy(env!("CARGO_BIN_EXE_gway-node-exec-approved-audit"), &binary).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o555)).unwrap();
    // /run can itself be noexec. Only the isolated, root-owned artifact
    // mount is executable. The snapshot mount remains noexec and read-only.
    checked(
        Command::new("mount")
            .arg("--bind")
            .arg(&artifact_dir)
            .arg(&artifact_dir),
    );
    lab.artifact_mounted = true;
    checked(
        Command::new("mount")
            .args(["-o", "remount,bind,ro,nosuid,nodev,exec"])
            .arg(&artifact_dir),
    );
    let artifact = digest(&fs::read(&binary).unwrap());
    let manifest = root.join("manifest.json");
    let manifest_bytes = serde_json::to_vec(&json!({
        "backup_ref": "b".repeat(32),
        "cutoff_utc": "2026-12-29T00:00:00Z",
        "snapshot_bytes": image_bytes.len(),
        "snapshot_sha256": digest(&image_bytes),
        "source_schema": "legacy_python_requests_v1",
        "version": 1,
    }))
    .unwrap();
    fs::write(&manifest, &manifest_bytes).unwrap();
    fs::set_permissions(&manifest, fs::Permissions::from_mode(0o444)).unwrap();
    let now = OffsetDateTime::now_utc();
    let moment = |seconds| {
        (now + time::Duration::seconds(seconds))
            .format(&Rfc3339)
            .unwrap()
    };
    let grant = root.join("grant.json");
    let valid = json!({
        "artifact_commit": env::var("GITHUB_SHA").unwrap(),
        "artifact_sha256": artifact,
        "destination": output,
        "end_utc_exclusive": "2026-12-29",
        "expires_utc": moment(600),
        "job_ref": "a".repeat(32),
        "manifest": manifest,
        "manifest_sha256": digest(&manifest_bytes),
        "not_before_utc": moment(-60),
        "purpose": "node_exec_multiple_demand",
        "runner_uid": AUDITOR.parse::<u32>().unwrap(),
        "snapshot": live_view,
        "start_utc": "2026-12-01",
        "version": 1,
    });

    failed(
        unprivileged()
            .arg(&binary)
            .arg(&live_view)
            .args(["2026-12-01", "2026-12-29"])
            .output()
            .unwrap(),
    );
    failed(
        unprivileged()
            .arg(&binary)
            .args(["--custody", "ignored"])
            .output()
            .unwrap(),
    );
    for (field, value) in [
        ("runner_uid", json!(1)),
        ("not_before_utc", json!(moment(-100))),
        ("artifact_sha256", json!("0".repeat(64))),
        ("manifest_sha256", json!("0".repeat(64))),
        ("snapshot", json!(substitute.join("requests.sqlite"))),
    ] {
        let mut wrong = valid.clone();
        wrong[field] = value;
        if field == "not_before_utc" {
            wrong["expires_utc"] = json!(moment(-1));
        }
        write_grant(&wrong, &grant);
        failed(launch(&binary, &grant, LIMIT));
        assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
    }
    write_grant(&valid, &vault.join("foreign-grant.json"));
    failed(launch(&binary, &vault.join("foreign-grant.json"), LIMIT));

    let mut bounded = valid.clone();
    bounded["destination"] = json!(limited);
    write_grant(&bounded, &grant);
    failed(launch(&binary, &grant, 32));
    assert!(!limited.join("report.json").exists());

    write_grant(&valid, &grant);
    let first = launch(&binary, &grant, LIMIT);
    assert!(
        first.status.success(),
        "approved invocation failed: {:?}",
        first.stderr
    );
    assert!(first.stdout.is_empty());
    let report_file = output.join("report.json");
    let report = fs::read_to_string(&report_file).unwrap();
    let parsed: Value = serde_json::from_str(&report).unwrap();
    assert_eq!(parsed["audit"]["counts"]["scanned"], ROWS);
    assert_eq!(parsed["audit"]["sequence"]["and_chain"], ROWS);
    assert_eq!(parsed["approved_job"]["artifact_sha256"], json!(artifact));
    assert_eq!(
        fs::metadata(&report_file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    for confidential in [
        PRIVATE,
        "concurrent-secret",
        "git ",
        "manifest_sha256",
        "snapshot_sha256",
        root.to_str().unwrap(),
    ] {
        assert!(!report.contains(confidential), "{confidential}");
    }
    assert!(launch(&binary, &grant, LIMIT).status.success());
    assert_eq!(fs::read_to_string(&report_file).unwrap(), report);

    let mut conflict = valid;
    conflict["start_utc"] = json!("2026-12-02");
    write_grant(&conflict, &grant);
    failed(launch(&binary, &grant, LIMIT));
    assert_eq!(fs::read_to_string(&report_file).unwrap(), report);
    assert_eq!(fs::read(&image).unwrap(), image_bytes);
    println!(
        "VM custody: distinct UID, consistent WAL snapshot, read-only mount, restricted launcher, private aggregate, retry and resource controls verified"
    );
}

#[test]
fn demand_audit_custody_wal_snapshot() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = env::temp_dir().join(format!("gway-wal-{}-{stamp}", std::process::id()));
    directory(&root, 0o700);
    let _lab = Lab {
        root: root.clone(),
        mounted: false,
        artifact_mounted: false,
    };
    snapshot(&root.join("live.sqlite"), &root.join("backup.sqlite"));
}
