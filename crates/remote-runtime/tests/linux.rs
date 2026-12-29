#![cfg(target_os = "linux")]

use remote_protocol::RequestId;
use remote_runtime::linux::{Cancel, ProcessIdentity, StopRequest, SupervisedChild};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn sleep() -> Command {
    let mut command = Command::new("/bin/sleep");
    command
        .arg("30")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

#[test]
fn exit_status_is_observed_and_stays_separate_from_stop_reason() {
    let command = &mut Command::new("/bin/sh");
    command
        .current_dir("/")
        .env_clear()
        .env("GWAY_SYNTHETIC", "allowed");
    command.args([
        "-c",
        r#"test "$PWD" = / && test "$GWAY_SYNTHETIC" = allowed && exit 17; exit 99"#,
    ]);
    let child = SupervisedChild::spawn(RequestId::generate().unwrap(), command).unwrap();
    let observed = child
        .wait(
            Instant::now() + Duration::from_secs(3),
            &Cancel::new().unwrap(),
        )
        .unwrap();
    assert_eq!(observed.code, Some(17));
    assert_eq!(observed.signal, None);
    assert_eq!(observed.stop_requested, None);
}

#[test]
fn pidfd_wait_distinguishes_cancel_and_deadline_from_an_exit_code() {
    for request in [StopRequest::Cancellation, StopRequest::Deadline] {
        let child = SupervisedChild::spawn(RequestId::generate().unwrap(), &mut sleep()).unwrap();
        let cancel = Cancel::new().unwrap();
        let now = Instant::now();
        let deadline = match request {
            StopRequest::Cancellation => {
                let signal = cancel.clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(25));
                    signal.request().unwrap();
                });
                now + Duration::from_secs(3)
            }
            StopRequest::Deadline => now + Duration::from_millis(25),
        };
        let observed = child.wait(deadline, &cancel).unwrap();
        assert_eq!(observed.stop_requested, Some(request));
        assert_eq!(observed.signal, Some(9));
        assert_eq!(observed.code, None);
    }
}

#[test]
fn persisted_identity_only_reattaches_to_matching_live_task() {
    let id = RequestId::generate().unwrap();
    let child = SupervisedChild::spawn(id, &mut sleep()).unwrap();
    let path = std::env::temp_dir().join(format!("gway-process-{id}"));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(&serde_json::to_vec(&child.identity()).unwrap())
        .unwrap();
    file.sync_all().unwrap();
    drop(file);
    let bytes = fs::read(&path).unwrap();
    fs::remove_file(path).unwrap();

    let restored: ProcessIdentity = serde_json::from_slice(&bytes).unwrap();
    assert!(!restored.reattach(id).unwrap().unwrap().exited().unwrap());
    assert!(
        restored
            .reattach(RequestId::generate().unwrap())
            .unwrap()
            .is_none()
    );
    for (field, bad) in [
        ("boot_id", serde_json::json!(RequestId::generate().unwrap())),
        ("pid", serde_json::json!(-1)),
        ("start_ticks", serde_json::json!(u64::MAX)),
        ("namespace_inode", serde_json::json!(u64::MAX)),
    ] {
        let mut record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        record[field] = bad;
        let other: ProcessIdentity = serde_json::from_value(record).unwrap();
        assert!(other.reattach(id).unwrap().is_none(), "{field}");
    }

    let handle = restored.reattach(id).unwrap().unwrap();
    drop(child);
    assert!(handle.exited().unwrap());
    assert!(restored.reattach(id).unwrap().is_none());
}
