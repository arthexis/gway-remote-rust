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
        ("namespace_device", serde_json::json!(u64::MAX)),
    ] {
        let mut record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        record[field] = bad;
        let other: ProcessIdentity = serde_json::from_value(record).unwrap();
        let observed = other.reattach(id);
        if matches!(field, "pid" | "namespace_inode" | "namespace_device") {
            assert!(observed.is_err(), "{field}");
        } else {
            assert!(observed.unwrap().is_none(), "{field}");
        }
    }

    let handle = restored.reattach(id).unwrap().unwrap();
    drop(child);
    assert!(handle.exited().unwrap());
    assert!(restored.reattach(id).unwrap().is_none());
}

#[test]
fn stale_identity_with_another_live_pid_does_not_reattach_or_stop_it() {
    let first_id = RequestId::generate().unwrap();
    let first = SupervisedChild::spawn(first_id, &mut sleep()).unwrap();
    let mut stored = serde_json::to_value(first.identity()).unwrap();
    let first_handle = first.identity().reattach(first_id).unwrap().unwrap();
    drop(first);
    assert!(first_handle.exited().unwrap());

    // Linux procfs exposes start time in USER_HZ ticks. Leave a gap so the
    // second child represents a distinct start even on a fast runner.
    thread::sleep(Duration::from_millis(30));
    let second_id = RequestId::generate().unwrap();
    let second = SupervisedChild::spawn(second_id, &mut sleep()).unwrap();
    let second_record = serde_json::to_value(second.identity()).unwrap();
    assert_ne!(stored["start_ticks"], second_record["start_ticks"]);
    stored["pid"] = second_record["pid"].clone();
    let stale: ProcessIdentity = serde_json::from_value(stored).unwrap();
    assert!(stale.reattach(first_id).unwrap().is_none());
    assert!(
        !second
            .identity()
            .reattach(second_id)
            .unwrap()
            .unwrap()
            .exited()
            .unwrap()
    );
}

#[test]
fn a_waitable_exit_wins_over_pending_cancel_and_elapsed_deadline() {
    let id = RequestId::generate().unwrap();
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "exit 23"]);
    let child = SupervisedChild::spawn(id, &mut command).unwrap();
    // A quick child can become waitable before reattachment.
    if let Some(handle) = child.identity().reattach(id).unwrap() {
        let latest = Instant::now() + Duration::from_secs(5);
        while !handle.exited().unwrap() {
            assert!(Instant::now() < latest, "synthetic child failed to exit");
            thread::sleep(Duration::from_millis(1));
        }
    }
    let cancel = Cancel::new().unwrap();
    cancel.request().unwrap();
    let exit = child.wait(Instant::now(), &cancel).unwrap();
    assert_eq!(exit.code, Some(23));
    assert_eq!(exit.signal, None);
    assert_eq!(exit.stop_requested, None);
}

#[test]
fn spontaneous_signal_is_observed_without_a_supervisor_stop() {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", r#"kill -TERM "$$""#]);
    let child = SupervisedChild::spawn(RequestId::generate().unwrap(), &mut command).unwrap();
    let exit = child
        .wait(
            Instant::now() + Duration::from_secs(5),
            &Cancel::new().unwrap(),
        )
        .unwrap();
    assert_eq!(exit.code, None);
    assert_eq!(exit.signal, Some(15));
    assert_eq!(exit.stop_requested, None);
}
