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
