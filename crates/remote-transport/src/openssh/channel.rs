//! Linux one-shot OpenSSH channel. No user-selectable binary, options or command.
use super::OpenSshPlan;
use crate::{ExchangeError, LegacyChannel, PendingFollowup, ReceivedFollowup};
use remote_auth::{
    AuthenticatedNodeCall, AuthorizedPrincipal, LegacyEnrollmentSource, NodeRoute, ObservedPeer,
};
use rustix::{
    event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll},
    fs::{self as sys, MemfdFlags, OFlags, SealFlags},
    process::{Pid, PidfdFlags, pidfd_open},
};
use std::{
    fs,
    io::{self, Read, Write},
    os::fd::{AsFd, AsRawFd, OwnedFd},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

/// One-way local abort signal. Never sends a remote cancellation or retries.
#[derive(Clone)]
pub struct SshCancel(Arc<OwnedFd>);
impl SshCancel {
    pub fn new() -> io::Result<Self> {
        Ok(Self(Arc::new(eventfd(
            0,
            EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK,
        )?)))
    }
    pub fn cancel(&self) -> io::Result<()> {
        rustix::io::write(&*self.0, &1u64.to_ne_bytes())?;
        Ok(())
    }
}

type Current<'a> =
    dyn FnMut(Instant) -> io::Result<(LegacyEnrollmentSource, AuthorizedPrincipal)> + 'a;

impl PendingFollowup {
    /// The trusted installation supplies fresh enrollment and revalidates
    /// the current principal before and after SSH login. Its local reads must
    /// honor the same deadline. Require protected, atomically rotated key
    /// files, procfs and a dedicated service account.
    pub fn exchange_openssh(
        self,
        route: NodeRoute,
        mut current: impl FnMut(Instant) -> io::Result<(LegacyEnrollmentSource, AuthorizedPrincipal)>,
        cancel: SshCancel,
        deadline: Instant,
    ) -> Result<ReceivedFollowup, ExchangeError> {
        let channel = Channel::new(
            self.prior.binding().owner(),
            route,
            &mut current,
            cancel,
            deadline,
        )?;
        self.exchange(channel, deadline)
    }
}

impl crate::PendingSubmit {
    /// Connect using the same pinned OpenSSH adapter as result and cancel.
    /// The returned value must win the ledger claim before sending.
    pub fn authenticate_openssh<'a>(
        self,
        route: NodeRoute,
        current: &'a mut impl FnMut(
            Instant,
        )
            -> io::Result<(LegacyEnrollmentSource, AuthorizedPrincipal)>,
        cancel: SshCancel,
        deadline: Instant,
    ) -> Result<crate::AuthenticatedSubmit<impl LegacyChannel + 'a>, ExchangeError> {
        let channel = Channel::new(self.binding.owner(), route, current, cancel, deadline)?;
        self.authenticate(channel, deadline)
    }
}

impl<'a> Channel<'a> {
    fn new(
        owner: &remote_auth::RequestOwner,
        route: NodeRoute,
        current: &'a mut Current<'a>,
        cancel: SshCancel,
        deadline: Instant,
    ) -> Result<Self, ExchangeError> {
        if route.endpoint().node() != owner.node()
            || route.endpoint().host_key() != owner.host_key()
            || route.principal() != owner.principal()
            || !matches!(
                (owner.kind(), route.intent()),
                (
                    remote_auth::RequestKind::OrdinaryExecution,
                    remote_auth::NodeIntent::OrdinaryExecution
                ) | (
                    remote_auth::RequestKind::ProfiledExecution,
                    remote_auth::NodeIntent::ProfiledExecution
                )
            )
        {
            return Err(ExchangeError::Peer);
        }
        Ok(Self::for_route(route, current, cancel, deadline))
    }

    pub(crate) fn for_route(
        route: NodeRoute,
        current: &'a mut Current<'a>,
        cancel: SshCancel,
        deadline: Instant,
    ) -> Self {
        Self {
            route: Some(route),
            current,
            wait: Wait { cancel, deadline },
            child: None,
            pid: None,
        }
    }
}

struct Wait {
    cancel: SshCancel,
    deadline: Instant,
}
impl Wait {
    fn check(&self) -> io::Result<()> {
        let mut fds = [PollFd::new(&*self.cancel.0, PollFlags::IN)];
        if Instant::now() >= self.deadline || poll(&mut fds, Some(&Timespec::default()))? != 0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
    fn ready(&self, fd: &impl AsFd, event: PollFlags, exit: Option<&OwnedFd>) -> io::Result<()> {
        let mut fds = [
            PollFd::new(&*self.cancel.0, PollFlags::IN),
            PollFd::new(fd, event),
            PollFd::new(exit.unwrap_or(&self.cancel.0), PollFlags::IN),
        ];
        let left = self.deadline.saturating_duration_since(Instant::now());
        let timeout = Timespec::try_from(left).map_err(|_| io::ErrorKind::TimedOut)?;
        let count = if exit.is_some() { 3 } else { 2 };
        if poll(&mut fds[..count], Some(&timeout))? == 0
            || !fds[0].revents().is_empty()
            || Instant::now() >= self.deadline
        {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if !fds[2].revents().is_empty() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(())
    }
}

pub(crate) struct Channel<'a> {
    route: Option<NodeRoute>,
    current: &'a mut Current<'a>,
    wait: Wait,
    child: Option<Child>,
    pid: Option<OwnedFd>,
}

fn denied<T>(_: T) -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}
fn nonblocking(fd: &impl AsFd) -> io::Result<()> {
    sys::fcntl_setfl(fd, sys::fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    Ok(())
}

// OpenSSH 10.0p2 local diagnostic contract. Only enable the login function
// on the separate -E pipe. Never treat a banner, remote stderr, stdout,
// key offer or a successful spawn as authentication. Fail closed on drift.
fn verified_login(raw: &[u8], pid: u32, addr: std::net::Ipv4Addr, port: u16) -> bool {
    let Ok(text) = std::str::from_utf8(raw) else {
        return false;
    };
    let Some(line) = text
        .strip_suffix("\r\n")
        .and_then(|s| s.strip_prefix("sshconnect2.c:ssh_userauth2():"))
    else {
        return false;
    };
    let expected = format!(
        " (bin=/usr/bin/ssh, pid={pid}): Authenticated to {addr} ([{addr}]:{port}) using \"publickey\"."
    );
    line.strip_suffix(&expected)
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

impl LegacyChannel for Channel<'_> {
    fn authenticate(&mut self, deadline: Instant) -> io::Result<AuthenticatedNodeCall> {
        self.wait.deadline = deadline;
        self.wait.check()?;
        let route = self.route.take().ok_or(io::ErrorKind::InvalidInput)?;
        let (source, principal) = (self.current)(deadline)?;
        let target = source.ssh_target(&route, principal).map_err(denied)?;
        let plan = OpenSshPlan::from_target(&route, &target);
        // Snapshot only the verified public pins. The private key stays on
        // its original open inode. Never reopen either mutable name in ssh.
        let mut hosts = fs::File::from(sys::memfd_create(
            "pins",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?);
        hosts.write_all(target.verified_hosts())?;
        sys::fcntl_add_seals(
            &hosts,
            SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
        )?;
        let proc_path = format!("/proc/{}/fd", std::process::id());
        let key = target.identity_descriptor();
        let before = sys::fstat(key)?;
        let (events, signal) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?;
        nonblocking(&events)?;
        let mut cmd = Command::new("/usr/bin/ssh");
        cmd.arg("-E")
            .arg(format!("{proc_path}/{}", signal.as_raw_fd()))
            .args([
                "-oLogLevel=QUIET",
                "-oLogVerbose=sshconnect2.c:ssh_userauth2():*",
            ])
            .env_clear()
            .env("SSH_ASKPASS_REQUIRE", "never")
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for arg in plan.arguments() {
            if arg.starts_with("-oIdentityFile=") {
                cmd.arg(format!("-oIdentityFile={proc_path}/{}", key.as_raw_fd()));
            } else if arg.starts_with("-oUserKnownHostsFile=") {
                cmd.arg(format!(
                    "-oUserKnownHostsFile={proc_path}/{}",
                    hosts.as_raw_fd()
                ));
            } else {
                cmd.arg(arg);
            }
        }
        self.wait.check()?;
        let child = self.child.insert(cmd.spawn()?);
        let pid = Pid::from_raw(child.id() as i32).ok_or(io::ErrorKind::InvalidData)?;
        let exit = self.pid.insert(pidfd_open(pid, PidfdFlags::empty())?);
        nonblocking(child.stdin.as_ref().ok_or(io::ErrorKind::BrokenPipe)?)?;
        nonblocking(child.stdout.as_ref().ok_or(io::ErrorKind::BrokenPipe)?)?;
        let mut buf = [0; 1024];
        let mut len = 0;
        while len < buf.len() {
            self.wait.ready(&events, PollFlags::IN, Some(exit))?;
            let n = rustix::io::read(&events, &mut buf[len..])?;
            if n == 0 {
                return Err(denied(()));
            }
            len += n;
            if buf[..len].contains(&b'\n') {
                break;
            }
        }
        if !verified_login(
            &buf[..len],
            child.id(),
            route.endpoint().address(),
            route.endpoint().ssh_port(),
        ) {
            return Err(denied(()));
        }
        let (fresh, principal) = (self.current)(deadline)?;
        let selected = fresh.ssh_target(&route, principal).map_err(denied)?;
        let after = sys::fstat(selected.identity_descriptor())?;
        if before.st_dev != after.st_dev
            || before.st_ino != after.st_ino
            || before.st_ctime != after.st_ctime
            || before.st_ctime_nsec != after.st_ctime_nsec
            || selected.verified_hosts() != target.verified_hosts()
            || OpenSshPlan::from_target(&route, &selected).arguments() != plan.arguments()
            || child.try_wait()?.is_some()
        {
            return Err(denied(()));
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(denied)?
            .as_secs() as i64;
        let observed = ObservedPeer::from_verified_transport(route.endpoint().clone());
        let call = route
            .authenticate_peer(&fresh, principal, &observed, now)
            .map_err(denied)?;
        self.wait.check()?;
        Ok(call)
    }
    fn close_input(&mut self) -> io::Result<()> {
        self.wait.check()?;
        self.child
            .as_mut()
            .and_then(|c| c.stdin.take())
            .ok_or(io::ErrorKind::BrokenPipe)?;
        Ok(())
    }
    fn finish(mut self) -> io::Result<()> {
        self.wait.ready(
            self.pid.as_ref().ok_or(io::ErrorKind::BrokenPipe)?,
            PollFlags::IN,
            None,
        )?;
        let status = self
            .child
            .as_mut()
            .ok_or(io::ErrorKind::BrokenPipe)?
            .wait()?;
        self.child.take();
        if !status.success() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.wait.check()
    }
}
impl Write for Channel<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let input = self
            .child
            .as_mut()
            .and_then(|c| c.stdin.as_mut())
            .ok_or(io::ErrorKind::BrokenPipe)?;
        self.wait.ready(input, PollFlags::OUT, None)?;
        input.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.wait.check()
    }
}
impl Read for Channel<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let out = self
            .child
            .as_mut()
            .and_then(|c| c.stdout.as_mut())
            .ok_or(io::ErrorKind::BrokenPipe)?;
        self.wait.ready(out, PollFlags::IN, None)?;
        out.read(buf)
    }
}
impl Drop for Channel<'_> {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::verified_login;
    use std::net::Ipv4Addr;

    #[test]
    fn login_diagnostic_must_confirm_the_exact_enrolled_port() {
        let addr = Ipv4Addr::new(10, 254, 99, 7);
        for port in [22, 24004] {
            let line = format!(
                "sshconnect2.c:ssh_userauth2():384 (bin=/usr/bin/ssh, pid=42): Authenticated to {addr} ([{addr}]:{port}) using \"publickey\".\r\n"
            );
            assert!(verified_login(line.as_bytes(), 42, addr, port));
            assert!(!verified_login(line.as_bytes(), 42, addr, port + 1));
            assert!(!verified_login(line.as_bytes(), 43, addr, port));
        }
    }
}
