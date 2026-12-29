#![cfg(target_os = "linux")]

use remote_protocol::RequestId;
use remote_runtime::linux::{Cancel, CgroupRoot, ProcessIdentity, StopRequest, TreeIdentity};
use std::{
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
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
    for reason in [StopRequest::Cancellation, StopRequest::Deadline] {
        let id = RequestId::generate().unwrap();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "(while :; do /bin/sleep 0.02; done) & exit 17"]);
        let staged = root.stage(id, &command, 65534, 65534).unwrap();
        let group = staged.identity().tree().unwrap();
        let mut leader = serde_json::to_value(staged.identity()).unwrap();
        leader.as_object_mut().unwrap().remove("tree");
        let leader: ProcessIdentity = serde_json::from_value(leader).unwrap();
        let observer = root.reopen(group, id).unwrap();
        assert!(observer.populated().unwrap());
        let tree = staged.release().unwrap();
        let limit = Instant::now() + Duration::from_secs(3);
        while leader.reattach(id).unwrap().is_some() {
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
        drop(observer);
        std::fs::remove_dir(path.join(format!("gway-{id}"))).unwrap();
    }
}
