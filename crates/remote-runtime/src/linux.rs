//! Direct child supervision in a trusted Linux PID namespace and procfs.
use remote_protocol::RequestId;
use rustix::{
    event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll},
    io::Errno,
    process::{Pid, PidfdFlags, Signal, getpid, pidfd_open, pidfd_send_signal},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read},
    os::{
        fd::OwnedFd,
        unix::{fs::MetadataExt, process::ExitStatusExt},
    },
    process::{Child, Command},
    sync::Arc,
    time::Instant,
};

/// Store only in trusted node-owned records keyed by the request. A pidfd
/// is process-local and deliberately absent from the persistent record.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessIdentity {
    request_id: RequestId,
    pid: i32,
    boot_id: RequestId,
    start_ticks: u64,
    namespace_device: u64,
    namespace_inode: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tree: Option<TreeIdentity>,
}

impl ProcessIdentity {
    pub const fn request_id(self) -> RequestId {
        self.request_id
    }

    pub const fn tree(self) -> Option<TreeIdentity> {
        self.tree
    }

    /// Restore an observation handle for the same request and live task.
    /// For the original request, None means the old task is absent or its
    /// identity no longer matches. An error leaves liveness unresolved.
    /// Neither result supplies an exit code or authorizes replay.
    pub fn reattach(self, request_id: RequestId) -> io::Result<Option<ProcessHandle>> {
        if self.tree.is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if self.request_id != request_id || self.boot_id != boot_id()? {
            return Ok(None);
        }
        let namespace = fs::metadata("/proc/self/ns/pid")?;
        if self.pid <= 0
            || (namespace.dev(), namespace.ino()) != (self.namespace_device, self.namespace_inode)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let pid = Pid::from_raw(self.pid).ok_or(io::ErrorKind::InvalidData)?;
        let handle = match ProcessHandle::open(request_id, pid) {
            Ok(handle) => handle,
            Err(error) if error.raw_os_error() == Some(Errno::SRCH.raw_os_error()) => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        Ok(if handle.identity == self && !handle.exited()? {
            Some(handle)
        } else {
            None
        })
    }
}

pub struct ProcessHandle {
    identity: ProcessIdentity,
    pidfd: OwnedFd,
}

impl ProcessHandle {
    fn open(request_id: RequestId, pid: Pid) -> io::Result<Self> {
        let local_pid = getpid().as_raw_nonzero().get();
        let proc_self = proc_field("self/stat")?;
        if proc_self
            .split_once(' ')
            .and_then(|(id, _)| id.parse::<i32>().ok())
            != Some(local_pid)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let pidfd = pidfd_open(pid, PidfdFlags::empty())?;
        let raw = pid.as_raw_nonzero().get();
        let ns = fs::metadata(format!("/proc/{raw}/ns/pid"))?;
        let local_ns = fs::metadata("/proc/self/ns/pid")?;
        if (ns.dev(), ns.ino()) != (local_ns.dev(), local_ns.ino()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let stat = proc_field(&format!("{raw}/stat"))?;
        if stat
            .split_once(' ')
            .and_then(|(n, _)| n.parse::<i32>().ok())
            != Some(raw)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // comm can contain spaces, newlines and ')'. Field 3 follows
        // its final closing parenthesis. Field 22 is the start tick.
        let start_ticks = stat
            .rsplit_once(") ")
            .and_then(|(_, tail)| tail.split_ascii_whitespace().nth(19))
            .and_then(|n| n.parse().ok())
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(Self {
            identity: ProcessIdentity {
                request_id,
                pid: raw,
                boot_id: boot_id()?,
                start_ticks,
                namespace_device: ns.dev(),
                namespace_inode: ns.ino(),
                tree: None,
            },
            pidfd,
        })
    }

    pub fn exited(&self) -> io::Result<bool> {
        let mut fds = [PollFd::new(&self.pidfd, PollFlags::IN)];
        Ok(poll(&mut fds, Some(&Timespec::default()))? != 0)
    }
}

fn proc_field(name: &str) -> io::Result<String> {
    let mut bytes = Vec::new();
    File::open(format!("/proc/{name}"))?
        .take(4097)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 4096 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // Linux task names are arbitrary bytes. Numeric fields remain ASCII.
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn boot_id() -> io::Result<RequestId> {
    let raw = proc_field("sys/kernel/random/boot_id")?;
    let id = raw.trim_end_matches('\n');
    if id.len() != 36 || [8, 13, 18, 23].iter().any(|&i| id.as_bytes()[i] != b'-') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    id.replace('-', "")
        .parse()
        .map_err(|_| io::ErrorKind::InvalidData.into())
}

/// Local, one-way cancel notification. Construct a fresh signal per child.
#[derive(Clone)]
pub struct Cancel(Arc<OwnedFd>);

impl Cancel {
    pub fn new() -> io::Result<Self> {
        Ok(Self(Arc::new(eventfd(
            0,
            EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK,
        )?)))
    }
    pub fn request(&self) -> io::Result<()> {
        match rustix::io::write(&*self.0, &1u64.to_ne_bytes()) {
            Ok(_) | Err(Errno::AGAIN) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StopRequest {
    Cancellation,
    Deadline,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObservedExit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    /// Local SIGKILL sent successfully while the child was still waitable.
    /// Independent of the exit status eventually returned by the kernel.
    pub stop_requested: Option<StopRequest>,
}

/// Supervise an already-authorized direct child. The caller prepares all
/// command, cwd, environment, stdio and OS account settings before spawning.
/// The caller also owns the durable claim and child containment policy.
pub struct SupervisedChild {
    child: Child,
    process: ProcessHandle,
    reaped: bool,
}

impl SupervisedChild {
    pub fn spawn(request_id: RequestId, command: &mut Command) -> io::Result<Self> {
        let mut child = command.spawn()?;
        let process = Pid::from_raw(child.id() as i32)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
            .and_then(|pid| ProcessHandle::open(request_id, pid));
        match process {
            Ok(process) => Ok(Self {
                child,
                process,
                reaped: false,
            }),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(error)
            }
        }
    }

    pub const fn identity(&self) -> ProcessIdentity {
        self.process.identity
    }

    pub fn wait(mut self, deadline: Instant, cancel: &Cancel) -> io::Result<ObservedExit> {
        let mut fds = [
            PollFd::new(&self.process.pidfd, PollFlags::IN),
            PollFd::new(&*cancel.0, PollFlags::IN),
        ];
        let request = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let timeout = Timespec::try_from(left).map_err(|_| io::ErrorKind::InvalidInput)?;
            match poll(&mut fds, Some(&timeout)) {
                Ok(0) => break Some(StopRequest::Deadline),
                Ok(_) if !fds[0].revents().is_empty() => break None,
                Ok(_) => break Some(StopRequest::Cancellation),
                Err(Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            }
        };
        let stop_requested = if let Some(request) = request {
            if self.process.exited()? {
                None
            } else {
                match pidfd_send_signal(&self.process.pidfd, Signal::KILL) {
                    Ok(()) => Some(request),
                    Err(Errno::SRCH) => None,
                    Err(error) => return Err(error.into()),
                }
            }
        } else {
            None
        };
        let status = self.child.wait()?;
        self.reaped = true;
        Ok(ObservedExit {
            code: status.code(),
            signal: status.signal(),
            stop_requested,
        })
    }
}

impl Drop for SupervisedChild {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = pidfd_send_signal(&self.process.pidfd, Signal::KILL);
            let _ = self.child.wait();
        }
    }
}

mod cgroup;
pub use cgroup::{
    CapturedOutput, CgroupRoot, CgroupTree, STREAM_LIMIT, StagedTree, SupervisedTree, TreeIdentity,
    TreeResourceEvidence,
};
