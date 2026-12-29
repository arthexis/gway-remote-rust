//! Explicit Linux cgroup v2 containment. Trusted installation code owns the
//! hierarchy and account. Workloads cannot write its migration controls.
use super::*;
use remote_protocol::ProfileBinding;
use rustix::{
    fs::{AtFlags, Mode, OFlags, fstat, fstatfs, mkdirat, open, openat, unlinkat},
    process::geteuid,
};
use std::{
    io::{Seek, SeekFrom, Write},
    os::fd::AsRawFd,
    path::{Component, Path},
    process::{ChildStderr, ChildStdin, ChildStdout, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

mod capture;
pub use capture::{CapturedOutput, STREAM_LIMIT};

// Only the fixed, deprivileged helper can write the initial acknowledgement.
// When capturing output the payload follows it in the same stream.
const RELEASE_HELPER: &str = r#"
    deadline=$1 capture=$2
    shift 2
    now=$(/usr/bin/date +%s%6N) || exit 125
    [ "$now" -lt "$deadline" ] || exit 125
    printf '1' || exit 125
    if [ "$capture" = 1 ]; then exec "$@"; fi
    exec "$@" >/dev/null
"#;

const CGROUP2_MAGIC: u64 = 0x6367_7270;
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeIdentity {
    request_id: RequestId,
    boot_id: RequestId,
    root_device: u64,
    root_inode: u64,
    device: u64,
    inode: u64,
}

/// A dedicated, exclusively broker-managed cgroup v2 subtree. Open it from
/// protected installation configuration. Do not accept the root from RPCs.
pub struct CgroupRoot {
    directory: OwnedFd,
}

impl CgroupRoot {
    pub fn open(path: &Path) -> io::Result<Self> {
        if !geteuid().is_root()
            || !path.is_absolute()
            || !path.starts_with("/sys/fs/cgroup")
            || path == Path::new("/sys/fs/cgroup")
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut directory = open("/", DIRECTORY, Mode::empty())?;
        for component in path.components().skip(1) {
            let Component::Normal(name) = component else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            directory = openat(&directory, name, DIRECTORY, Mode::empty())?;
            protected(&directory)?;
            if fstatfs(&directory)?.f_type as u64 == CGROUP2_MAGIC {
                // Migration to a sibling also requires write access at the
                // common ancestor. The workload account must lack it.
                let members = openat(
                    &directory,
                    "cgroup.procs",
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )?;
                protected(&members)?;
            }
        }
        if fstatfs(&directory)?.f_type as u64 != CGROUP2_MAGIC {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok(Self { directory })
    }

    /// Create a fresh per-request group and move a gated helper into it.
    /// The fixed helper never executes the requested program before release.
    /// Only absolute programs with no custom cwd or environment are supported.
    /// The installation chooses a non-privileged account that cannot move
    /// tasks out of this subtree. No ambient or inherited capabilities remain.
    pub fn stage(
        &self,
        request_id: RequestId,
        command: &Command,
        uid: u32,
        gid: u32,
    ) -> io::Result<StagedTree> {
        self.stage_inner(request_id, command, uid, gid, false, None)
    }

    pub fn stage_captured(
        &self,
        request_id: RequestId,
        command: &Command,
        uid: u32,
        gid: u32,
    ) -> io::Result<StagedTree> {
        self.stage_inner(request_id, command, uid, gid, true, None)
    }

    /// Stage capture under the exact legacy profile memory ceiling and the
    /// Python worker's 32-task ceiling. The caller still owns admission and
    /// must enforce its concurrency and deadlines independently.
    pub fn stage_profiled(
        &self,
        request_id: RequestId,
        command: &Command,
        uid: u32,
        gid: u32,
        profile: ProfileBinding,
    ) -> io::Result<StagedTree> {
        self.stage_inner(request_id, command, uid, gid, true, Some(profile))
    }

    /// The opt-in broker must run in a separate service subgroup. Enable
    /// controllers only on this protected, otherwise process-free parent.
    pub fn enable_profile_controllers(&self) -> io::Result<()> {
        let members = protected_control(&self.directory, "cgroup.procs")?;
        if !read_small(std::fs::File::from(members))?.trim().is_empty() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let control = openat(
            &self.directory,
            "cgroup.subtree_control",
            OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        protected(&control)?;
        const ENABLE: &[u8] = b"+memory +pids";
        if rustix::io::write(&control, ENABLE)? != ENABLE.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let active = protected_control(&self.directory, "cgroup.subtree_control")?;
        let active = read_small(std::fs::File::from(active))?;
        if !["memory", "pids"]
            .into_iter()
            .all(|name| active.split_ascii_whitespace().any(|word| word == name))
        {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok(())
    }

    /// Check current headroom at every cgroup ancestor and on the host.
    /// This is a point-in-time admission check, not a reservation of memory
    /// or tasks against other workloads. Kernel ceilings still apply.
    pub fn verify_profile_headroom(&self, profile: ProfileBinding) -> io::Result<()> {
        let bytes = profile.memory_bytes().get();
        let mut host = String::new();
        std::fs::File::open("/proc/meminfo")?
            .take(16_384)
            .read_to_string(&mut host)?;
        let kib = host
            .lines()
            .find_map(|line| line.strip_prefix("MemAvailable:"))
            .and_then(|value| value.trim().strip_suffix("kB"))
            .and_then(|value| value.trim().parse::<u64>().ok())
            .ok_or(io::ErrorKind::InvalidData)?;
        if kib.saturating_mul(1024) < bytes {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let mut directory = openat(&self.directory, ".", DIRECTORY, Mode::empty())?;
        let origin = mount_id(&directory)?;
        loop {
            // cgroup.type is a kernel-provided non-root file, independent
            // of controller delegation. A mount boundary alone does not
            // identify the cgroup hierarchy root.
            let is_nonroot = match protected_control(&directory, "cgroup.type") {
                Ok(_) => true,
                Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                Err(error) => return Err(error),
            };
            if is_nonroot {
                check_headroom(&directory, "memory.max", "memory.current", bytes)?;
                check_headroom(&directory, "pids.max", "pids.current", 32)?;
            }

            let parent = openat(&directory, "..", DIRECTORY, Mode::empty())?;
            let child_stat = fstat(&directory)?;
            let parent_stat = fstat(&parent)?;
            let boundary = fstatfs(&parent)?.f_type as u64 != CGROUP2_MAGIC
                || mount_id(&parent)? != origin
                || (child_stat.st_dev, child_stat.st_ino)
                    == (parent_stat.st_dev, parent_stat.st_ino);
            if boundary && !is_nonroot {
                protected_control(&directory, "cgroup.controllers")?;
                return Ok(());
            }
            if boundary || !is_nonroot {
                // Do not follow a bind mount's parent into a sibling
                // hierarchy and mistake it for the true ancestor chain.
                return Err(io::ErrorKind::Unsupported.into());
            }
            protected(&parent)?;
            directory = parent;
        }
    }

    fn stage_inner(
        &self,
        request_id: RequestId,
        command: &Command,
        uid: u32,
        gid: u32,
        capture: bool,
        profile: Option<ProfileBinding>,
    ) -> io::Result<StagedTree> {
        if uid == 0
            || gid == 0
            || !Path::new(command.get_program()).is_absolute()
            || command.get_current_dir().is_some()
            || command.get_envs().next().is_some()
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if let Some(profile) = profile {
            self.verify_profile_headroom(profile)?;
        }
        mkdirat(
            &self.directory,
            group_name(request_id),
            Mode::RUSR | Mode::WUSR | Mode::XUSR,
        )?;
        let tree = self.open_group(request_id)?;
        if tree.populated()? {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        if read_small(tree.control("cgroup.type", OFlags::RDONLY)?)?.trim() != "domain" {
            return Err(io::ErrorKind::Unsupported.into());
        }
        if let Some(profile) = profile {
            // Verify before a helper exists, so unsupported delegation can
            // neither launch a payload nor leave a partly configured group.
            let limits = tree
                .set_ceiling("memory.max", profile.memory_bytes().get())
                .and_then(|()| tree.set_ceiling("pids.max", 32));
            if let Err(error) = limits {
                unlinkat(&self.directory, group_name(request_id), AtFlags::REMOVEDIR)?;
                return Err(error);
            }
        }
        let mut members = tree.control("cgroup.procs", OFlags::WRONLY)?;
        // Open kill before spawning to fail closed on unsupported kernels
        // or read-only hierarchies.
        let _kill = tree.control("cgroup.kill", OFlags::WRONLY)?;
        let mut gated = Command::new("/bin/sh");
        gated
            .env_clear()
            .current_dir("/")
            .args([
                "-c",
                r#"
                    IFS= read -r deadline || exit 125
                    exec </dev/null
                    uid=$1 gid=$2 capture=$3
                    shift 3
                    guard=$1
                    shift
                    exec /usr/bin/setpriv --reuid "$uid" --regid "$gid" --clear-groups --no-new-privs --bounding-set=-all --inh-caps=-all --ambient-caps=-all -- /bin/sh -c "$guard" gway-release "$deadline" "$capture" "$@"
                "#,
                "gway-cgroup",
            ])
            .arg(uid.to_string())
            .arg(gid.to_string())
            .arg(if capture { "1" } else { "0" })
            .arg(RELEASE_HELPER)
            .arg(command.get_program())
            .args(command.get_args())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if capture { Stdio::piped() } else { Stdio::null() });
        let mut child = SupervisedChild::spawn(request_id, &mut gated)?;
        // Keep the unreaped child owned while writing its PID. It cannot
        // fork the untrusted payload while its input gate remains closed.
        // cgroup.procs parses each write as a separate PID.
        members.write_all(child.child.id().to_string().as_bytes())?;
        if !tree.populated()? {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let gate = child.child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let acknowledgement = child.child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let output = if capture {
            let stderr = child.child.stderr.take().ok_or(io::ErrorKind::BrokenPipe)?;
            TreeOutput::Captured(capture::Capture::start(acknowledgement, stderr)?)
        } else {
            TreeOutput::Discarded(acknowledgement)
        };
        child.process.identity.tree = Some(tree.identity);
        Ok(StagedTree {
            tree: SupervisedTree {
                tree,
                child,
                output: Some(output),
                finished: false,
                profiled: profile.is_some(),
            },
            gate,
        })
    }

    pub fn reopen(&self, identity: TreeIdentity, request_id: RequestId) -> io::Result<CgroupTree> {
        if identity.request_id != request_id || identity.boot_id != boot_id()? {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let tree = self.open_group(request_id)?;
        if tree.identity != identity {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(tree)
    }

    fn open_group(&self, request_id: RequestId) -> io::Result<CgroupTree> {
        let directory = openat(
            &self.directory,
            group_name(request_id),
            DIRECTORY,
            Mode::empty(),
        )?;
        protected(&directory)?;
        if fstatfs(&directory)?.f_type as u64 != CGROUP2_MAGIC {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let root = fstat(&self.directory)?;
        let group = fstat(&directory)?;
        Ok(CgroupTree {
            directory,
            identity: TreeIdentity {
                request_id,
                boot_id: boot_id()?,
                root_device: root.st_dev,
                root_inode: root.st_ino,
                device: group.st_dev,
                inode: group.st_ino,
            },
        })
    }
}

fn mount_id(fd: &OwnedFd) -> io::Result<u64> {
    let info = read_small(std::fs::File::open(format!(
        "/proc/self/fdinfo/{}",
        fd.as_raw_fd()
    ))?)?;
    info.lines()
        .find_map(|line| line.strip_prefix("mnt_id:"))
        .and_then(|id| id.trim().parse().ok())
        .ok_or_else(|| io::ErrorKind::InvalidData.into())
}

fn protected_control(directory: &OwnedFd, name: &str) -> io::Result<OwnedFd> {
    let fd = openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    protected(&fd)?;
    Ok(fd)
}

fn check_headroom(
    directory: &OwnedFd,
    ceiling: &str,
    current: &str,
    needed: u64,
) -> io::Result<()> {
    let read = |name| read_small(std::fs::File::from(protected_control(directory, name)?));
    let ceiling = read(ceiling)?;
    if ceiling.trim() == "max" {
        return Ok(());
    }
    let number = |text: &str| {
        text.trim()
            .parse::<u64>()
            .map_err(|_| io::ErrorKind::InvalidData)
    };
    if number(&ceiling)?.saturating_sub(number(&read(current)?)?) < needed {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TreeResourceEvidence {
    pub oom_kills: u64,
    pub task_limit_hits: u64,
}

fn group_name(id: RequestId) -> String {
    format!("gway-{id}")
}

fn protected(fd: &OwnedFd) -> io::Result<()> {
    let info = fstat(fd)?;
    if info.st_uid != 0 || info.st_mode & 0o022 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

pub struct CgroupTree {
    directory: OwnedFd,
    identity: TreeIdentity,
}

impl CgroupTree {
    fn resource_evidence(&self) -> io::Result<TreeResourceEvidence> {
        let counter = |control, key: &str| -> io::Result<u64> {
            read_small(self.control(control, OFlags::RDONLY)?)?
                .lines()
                .filter_map(|line| line.split_once(' '))
                .find_map(|(name, value)| (name == key).then_some(value))
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| io::ErrorKind::InvalidData.into())
        };
        Ok(TreeResourceEvidence {
            oom_kills: counter("memory.events.local", "oom_kill")?,
            task_limit_hits: counter("pids.events", "max")?,
        })
    }

    fn set_ceiling(&self, control: &str, value: u64) -> io::Result<()> {
        let fd = self.control(control, OFlags::WRONLY)?;
        // A cgroup control write is one complete command.
        let text = value.to_string();
        if rustix::io::write(&fd, text.as_bytes())? != text.len()
            || read_small(self.control(control, OFlags::RDONLY)?)?.trim() != text
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    fn control(&self, name: &str, access: OFlags) -> io::Result<File> {
        let fd = openat(
            &self.directory,
            name,
            access | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        protected(&fd)?;
        Ok(File::from(fd))
    }

    pub fn populated(&self) -> io::Result<bool> {
        populated(&mut self.control("cgroup.events", OFlags::RDONLY)?)
    }

    /// Kernel cgroup.kill covers concurrent fork and descendants. The FD
    /// stays scoped to the verified cgroup and never refers to numeric PIDs.
    pub fn kill(&self) -> io::Result<()> {
        self.control("cgroup.kill", OFlags::WRONLY)?.write_all(b"1")
    }

    /// Wait for this verified group to drain. A recovered supervisor has
    /// no child wait status even when it observes the group becoming empty.
    pub fn wait_empty(
        &self,
        deadline: Instant,
        cancel: &Cancel,
    ) -> io::Result<Option<StopRequest>> {
        let mut events = self.control("cgroup.events", OFlags::RDONLY)?;
        let mut stop_requested = None;
        while populated(&mut events)? {
            if stop_requested.is_some() {
                let mut fds = [PollFd::new(&events, PollFlags::PRI)];
                match poll(&mut fds, None) {
                    Ok(_) | Err(Errno::INTR) => continue,
                    Err(e) => return Err(e.into()),
                }
            }
            let mut fds = [
                PollFd::new(&events, PollFlags::PRI),
                PollFd::new(&*cancel.0, PollFlags::IN),
            ];
            let timeout = Timespec::try_from(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| io::ErrorKind::InvalidInput)?;
            let reason = match poll(&mut fds, Some(&timeout)) {
                Ok(0) => StopRequest::Deadline,
                Ok(_) if fds[1].revents().contains(PollFlags::IN) => StopRequest::Cancellation,
                Ok(_) | Err(Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            };
            if populated(&mut events)? {
                self.kill()?;
                stop_requested = Some(reason);
            }
        }
        Ok(stop_requested)
    }
}

fn read_small(reader: impl Read) -> io::Result<String> {
    let mut text = String::new();
    reader.take(1025).read_to_string(&mut text)?;
    if text.len() > 1024 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

fn populated(events: &mut File) -> io::Result<bool> {
    events.seek(SeekFrom::Start(0))?;
    let text = read_small(events)?;
    parse_population(&text)
}

fn parse_population(text: &str) -> io::Result<bool> {
    let mut matching = text
        .lines()
        .filter_map(|line| line.strip_prefix("populated "));
    match (matching.next(), matching.next()) {
        (Some("0"), None) => Ok(false),
        (Some("1"), None) => Ok(true),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

pub struct StagedTree {
    tree: SupervisedTree,
    gate: ChildStdin,
}

impl StagedTree {
    pub fn identity(&self) -> ProcessIdentity {
        self.tree.child.identity()
    }

    /// Release only after the node ledger commits this exact identity.
    /// The absolute Unix deadline is also checked by the gated child.
    pub fn release(mut self, expires_at: i64) -> io::Result<SupervisedTree> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let now = i64::try_from(now.as_micros()).map_err(io::Error::other)?;
        if now >= expires_at {
            return Err(io::ErrorKind::TimedOut.into());
        }
        writeln!(self.gate, "{expires_at}")?;
        drop(self.gate);
        Ok(self.tree)
    }
}

pub struct SupervisedTree {
    tree: CgroupTree,
    child: SupervisedChild,
    output: Option<TreeOutput>,
    finished: bool,
    profiled: bool,
}

enum TreeOutput {
    Captured(capture::Capture),
    Discarded(ChildStdout),
}

impl SupervisedTree {
    pub fn identity(&self) -> ProcessIdentity {
        self.child.identity()
    }
    pub fn wait(self, deadline: Instant, cancel: &Cancel) -> io::Result<ObservedExit> {
        self.wait_for_output(deadline, cancel).map(|(exit, _)| exit)
    }

    pub fn wait_for_output(
        self,
        deadline: Instant,
        cancel: &Cancel,
    ) -> io::Result<(ObservedExit, Option<CapturedOutput>)> {
        self.wait_with_resources(deadline, cancel)
            .map(|(exit, capture, _)| (exit, capture))
    }

    pub fn wait_with_resources(
        mut self,
        deadline: Instant,
        cancel: &Cancel,
    ) -> io::Result<(
        ObservedExit,
        Option<CapturedOutput>,
        Option<TreeResourceEvidence>,
    )> {
        let stop_requested = self.tree.wait_empty(deadline, cancel)?;
        let status = self.child.child.wait()?;
        self.child.reaped = true;
        self.finished = true;
        let output = self.output.take().ok_or(io::ErrorKind::InvalidData)?;
        let capture = match output {
            TreeOutput::Captured(capture) => capture.finish()?,
            TreeOutput::Discarded(mut stdout) => {
                let mut acknowledged = [0];
                if stdout.read(&mut acknowledged)? != 1 || acknowledged != *b"1" {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                None
            }
        };
        let resources = if self.profiled {
            // A missing or unreadable counter is unavailable evidence,
            // never a reason to discard wait status or infer a cause.
            self.tree.resource_evidence().ok()
        } else {
            None
        };
        Ok((
            ObservedExit {
                code: status.code(),
                signal: status.signal(),
                stop_requested,
            },
            capture,
            resources,
        ))
    }
}

impl Drop for SupervisedTree {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.tree.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn helper_rechecks_deadline_and_only_acknowledges_live_release() {
        for (deadline, code, ack) in [
            ("1", 125, b"".as_slice()),
            ("9223372036854775807", 17, b"1"),
        ] {
            let result = Command::new("/bin/sh")
                .env_clear()
                .args([
                    "-c",
                    RELEASE_HELPER,
                    "gway-release",
                    deadline,
                    "0",
                    "/bin/sh",
                    "-c",
                    "echo hidden; exit 17",
                ])
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(code));
            assert_eq!(result.stdout, ack);
        }
    }

    #[test]
    fn requires_unambiguous_populated_flag() {
        assert!(!parse_population("populated 0\nfrozen 0\n").unwrap());
        assert!(parse_population("populated 1\nfrozen 0\n").unwrap());
        for invalid in ["", "populated 2\n", "populated 0\npopulated 1\n"] {
            assert!(parse_population(invalid).is_err());
        }
    }
}
