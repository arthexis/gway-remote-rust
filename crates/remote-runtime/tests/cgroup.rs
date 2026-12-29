#![cfg(target_os = "linux")]

use remote_protocol::RequestId;
use remote_runtime::linux::{Cancel, CgroupRoot, StopRequest, TreeIdentity};
use std::{
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[test]
fn refuses_untrusted_or_unavailable_cgroup_roots() {
    for path in [
        Path::new("/tmp"),
        Path::new("/sys/fs/cgroup"),
        Path::new("relative-root"),
    ] {
        assert!(CgroupRoot::open(path).is_err());
    }
    let missing = PathBuf::from(format!(
        "/sys/fs/cgroup/gway-missing-{}",
        RequestId::generate().unwrap()
    ));
    assert!(CgroupRoot::open(&missing).is_err());
}

// Run only against a dedicated disposable root-owned cgroup v2 subtree.
// A configured root is mandatory for this kernel exercise.
#[test]
fn delegated_tree_contains_forks_after_leader_exits() {
    let Some(path) = std::env::var_os("GWAY_TEST_CGROUP_ROOT").map(PathBuf::from) else {
        eprintln!("delegated cgroup v2 fixture unavailable");
        return;
    };
    let root = CgroupRoot::open(&path).unwrap();
    let sibling_id = RequestId::generate().unwrap();
    let mut sibling_command = Command::new("/bin/sleep");
    sibling_command.arg("30");
    let sibling = root
        .stage(sibling_id, &sibling_command, 65534, 65534)
        .unwrap();
    let sibling_identity = sibling.identity().tree().unwrap();
    let sibling_tree = sibling.release(now_micros() + 20_000_000).unwrap();
    let sibling_group = root.reopen(sibling_identity, sibling_id).unwrap();
    for reason in [StopRequest::Cancellation, StopRequest::Deadline] {
        let id = RequestId::generate().unwrap();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "(while :; do /bin/sleep 0.02; done) & exit 17"]);
        let staged = root.stage(id, &command, 65534, 65534).unwrap();
        let group = staged.identity().tree().unwrap();
        let leader = serde_json::to_value(staged.identity()).unwrap();
        let stat = format!("/proc/{}/stat", leader["pid"].as_i64().unwrap());
        let observer = root.reopen(group, id).unwrap();
        assert!(observer.populated().unwrap());
        let tree = staged.release(now_micros() + 10_000_000).unwrap();
        let limit = Instant::now() + Duration::from_secs(3);
        while !std::fs::read_to_string(&stat)
            .unwrap()
            .rsplit_once(") ")
            .unwrap()
            .1
            .starts_with("Z ")
        {
            assert!(Instant::now() < limit, "leader did not exit");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            observer.populated().unwrap(),
            "descendants should still be alive"
        );
        let mut wrong = serde_json::to_value(group).unwrap();
        wrong["inode"] = serde_json::json!(u64::MAX);
        assert!(
            root.reopen(serde_json::from_value::<TreeIdentity>(wrong).unwrap(), id)
                .is_err()
        );
        assert!(observer.populated().unwrap());
        let cancel = Cancel::new().unwrap();
        let deadline = if reason == StopRequest::Cancellation {
            cancel.request().unwrap();
            Instant::now() + Duration::from_secs(3)
        } else {
            Instant::now()
        };
        let exit = tree.wait(deadline, &cancel).unwrap();
        assert_eq!(exit.code, Some(17));
        assert_eq!(exit.signal, None);
        assert_eq!(exit.stop_requested, Some(reason));
        assert!(!observer.populated().unwrap());
        assert!(root.reopen(group, sibling_id).is_err());
        assert!(sibling_group.populated().unwrap());
        drop(observer);
        std::fs::remove_dir(path.join(format!("gway-{id}"))).unwrap();
    }
    let cancel = Cancel::new().unwrap();
    cancel.request().unwrap();
    // The sibling may be stopped before the helper acknowledges. Its group
    // must still drain, regardless of whether there is a payload exit.
    let _ = sibling_tree.wait(Instant::now() + Duration::from_secs(3), &cancel);
    assert!(!sibling_group.populated().unwrap());
    std::fs::remove_dir(path.join(format!("gway-{sibling_id}"))).unwrap();
}

fn now_micros() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_micros()
        .try_into()
        .unwrap()
}

#[test]
fn delegated_tree_rechecks_deadline_when_a_frozen_gate_is_read_late() {
    let Some(path) = std::env::var_os("GWAY_TEST_CGROUP_ROOT").map(PathBuf::from) else {
        eprintln!("delegated cgroup v2 fixture unavailable");
        return;
    };
    let root = CgroupRoot::open(&path).unwrap();
    let id = RequestId::generate().unwrap();
    let command = Command::new("/bin/true");
    let staged = root.stage(id, &command, 65534, 65534).unwrap();
    let observer = root.reopen(staged.identity().tree().unwrap(), id).unwrap();
    let group = path.join(format!("gway-{id}"));
    let freezer = group.join("cgroup.freeze");
    std::fs::write(&freezer, "1").unwrap();
    let limit = Instant::now() + Duration::from_secs(3);
    while !std::fs::read_to_string(group.join("cgroup.events"))
        .unwrap()
        .lines()
        .any(|line| line == "frozen 1")
    {
        assert!(
            Instant::now() < limit,
            "freezing the staged helper timed out"
        );
        thread::sleep(Duration::from_millis(5));
    }
    let expires_at = now_micros() + 500_000;
    let tree = staged.release(expires_at).unwrap();
    while now_micros() < expires_at {
        thread::sleep(Duration::from_millis(5));
    }
    std::fs::write(&freezer, "0").unwrap();
    let error = tree
        .wait(
            Instant::now() + Duration::from_secs(3),
            &Cancel::new().unwrap(),
        )
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(!observer.populated().unwrap());
    std::fs::remove_dir(group).unwrap();
}

#[test]
fn delegated_tree_profiles_verify_memory_and_task_ceilings_before_release() {
    use remote_protocol::ProfileBinding;
    use std::fs;

    let Some(path) = std::env::var_os("GWAY_TEST_CGROUP_ROOT").map(PathBuf::from) else {
        eprintln!("delegated cgroup v2 fixture unavailable");
        return;
    };
    let root = CgroupRoot::open(&path).unwrap();
    let no_delegation = path.join("missing-controllers");
    fs::create_dir(&no_delegation).unwrap();
    let missing = CgroupRoot::open(&no_delegation).unwrap();
    let id = RequestId::generate().unwrap();
    let mut command = Command::new("/bin/sh");
    command.args([
        "-c",
        "printf synthetic-out; printf synthetic-err >&2; exec /bin/sleep 20",
    ]);
    assert!(
        missing
            .stage_profiled(
                id,
                &command,
                65534,
                65534,
                ProfileBinding::from_wire(300, 2, None).unwrap(),
            )
            .is_err()
    );
    assert!(!no_delegation.join(format!("gway-{id}")).exists());
    fs::remove_dir(no_delegation).unwrap();

    fs::write(path.join("cgroup.subtree_control"), "+memory +pids").unwrap();
    for (seconds, version, memory, ceiling) in [
        (300, 2, None, 134_217_728),
        (900, 2, None, 134_217_728),
        (300, 3, Some(536_870_912), 536_870_912),
        (900, 3, Some(1_073_741_824), 1_073_741_824),
    ] {
        let id = RequestId::generate().unwrap();
        let profile = ProfileBinding::from_wire(seconds, version, memory).unwrap();
        let group = path.join(format!("gway-{id}"));
        let staged = root
            .stage_profiled(id, &command, 65534, 65534, profile)
            .unwrap();
        assert_eq!(
            fs::read_to_string(group.join("memory.max"))
                .unwrap()
                .trim()
                .parse::<u64>()
                .unwrap(),
            ceiling
        );
        assert_eq!(
            fs::read_to_string(group.join("pids.max")).unwrap().trim(),
            "32"
        );
        let identity = serde_json::to_value(staged.identity()).unwrap();
        let comm = format!("/proc/{}/comm", identity["pid"].as_u64().unwrap());
        let worker = staged.release(now_micros() + 5_000_000).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while fs::read_to_string(&comm).unwrap().trim() != "sleep" {
            assert!(Instant::now() < deadline, "payload did not start");
            thread::sleep(Duration::from_millis(5));
        }
        // The shortened lab deadline exercises the real stop path without
        // waiting 300 or 900 seconds. It does not alter the profile contract.
        let (result, output) = worker
            .wait_for_output(
                Instant::now() + Duration::from_millis(500),
                &Cancel::new().unwrap(),
            )
            .unwrap();
        assert_eq!(result.stop_requested, Some(StopRequest::Deadline));
        let output = output.unwrap();
        assert_eq!(output.stdout, b"synthetic-out");
        assert_eq!(output.stderr, b"synthetic-err");
        fs::remove_dir(group).unwrap();
    }
}

#[test]
fn delegated_tree_rejects_incomplete_bind_mount_view() {
    use remote_protocol::ProfileBinding;
    use std::{fs, io::ErrorKind};

    let Some(path) = std::env::var_os("GWAY_TEST_CGROUP_ROOT").map(PathBuf::from) else {
        eprintln!("delegated cgroup v2 fixture unavailable");
        return;
    };
    // Hosted CI calls this case inside a private mount namespace. The view
    // has a cgroup2 parent, but it is not the bound subtree's real parent.
    let source = path.join("bind-view-source");
    let view = path.join("bind-view-target");
    fs::write(path.join("cgroup.subtree_control"), "+memory +pids").unwrap();
    fs::create_dir(&source).unwrap();
    fs::create_dir(&view).unwrap();
    assert!(
        Command::new("/usr/bin/mount")
            .arg("--bind")
            .arg(&source)
            .arg(&view)
            .status()
            .unwrap()
            .success()
    );
    let root = CgroupRoot::open(&view).unwrap();
    let profile = ProfileBinding::from_wire(300, 2, None).unwrap();
    fs::write(source.join("memory.max"), "67108864").unwrap();
    assert_eq!(
        root.verify_profile_headroom(profile).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    fs::write(source.join("memory.max"), "268435456").unwrap();
    fs::write(source.join("pids.max"), "31").unwrap();
    assert_eq!(
        root.verify_profile_headroom(profile).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    fs::write(source.join("pids.max"), "64").unwrap();
    assert_eq!(
        root.verify_profile_headroom(profile).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    drop(root);
    assert!(
        Command::new("/usr/bin/umount")
            .arg(&view)
            .status()
            .unwrap()
            .success()
    );
    fs::remove_dir(view).unwrap();
    fs::remove_dir(source).unwrap();
}
