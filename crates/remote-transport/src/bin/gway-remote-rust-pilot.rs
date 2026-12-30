//! Pilot-only broker and forced-command relay. The deployment selects
//! distinct local accounts and enrolls the gateway through SSH.
#[cfg(target_os = "linux")]
#[path = "gway-remote-rust-pilot/authority.rs"]
mod authority;

#[cfg(target_os = "linux")]
mod linux {
    use super::authority;
    use remote_auth::PinnedEndpoint;
    use remote_ledger::{WriterByteBudget, WriterSession};
    use remote_protocol::{LEGACY_MAX_REQUEST_BYTES, LEGACY_RUNTIME_SECONDS, LegacyOperation};
    use remote_runtime::linux::CgroupRoot;
    use remote_transport::{
        ExecutionReceiver, LinuxCanaryBackend, LinuxProfilePolicy, relay_broker,
    };
    use rustix::{
        event::{PollFd, PollFlags, Timespec, poll},
        fs::chown,
        process::{Gid, geteuid},
    };
    use serde::Deserialize;
    use std::{
        fs::{self, File},
        io::{self, Read},
        num::{NonZeroU32, NonZeroU64},
        os::unix::{
            fs::{MetadataExt, PermissionsExt},
            net::UnixListener,
        },
        path::{Component, Path},
        process::Command,
        time::Duration,
    };

    const CONFIG: &str = "/etc/gway-remote-rust-pilot/broker.json";
    const SOCKET: &str = "/run/gway-remote-rust-pilot/requests.sock";
    const GUARDED_SOCKET: &str = "/run/gway-remote-rust-pilot/guarded.sock";
    const LEDGER: &str = "/var/lib/gway-remote-rust-pilot/ledger.sqlite";
    const CGROUP: &str = "/sys/fs/cgroup/system.slice/gway-remote-rust-pilot.service";

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Config {
        node: String,
        address: std::net::Ipv4Addr,
        host_key_sha256: String,
        principal: String,
        ssh_uid: NonZeroU32,
        ssh_gid: NonZeroU32,
        workload_uid: NonZeroU32,
        workload_gid: NonZeroU32,
        #[serde(default)]
        retain_output: bool,
        #[serde(default)]
        guarded: bool,
        #[serde(default)]
        enable_profiles: bool,
        profile_policy: Option<LinuxProfilePolicy>,
    }

    #[derive(Debug)]
    enum Stage {
        Configuration,
        Ledger,
        Cgroup,
        Socket,
        Arguments,
        Authority,
    }

    pub(super) fn protected_directory(path: &Path) -> io::Result<()> {
        let mut cumulative = std::path::PathBuf::from("/");
        if !path.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        for part in path.components().skip(1) {
            let Component::Normal(part) = part else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            cumulative.push(part);
            let metadata = fs::symlink_metadata(&cumulative)?;
            if !metadata.is_dir() || metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        Ok(())
    }

    fn config() -> io::Result<Config> {
        let path = Path::new(CONFIG);
        protected_directory(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        let metadata = fs::symlink_metadata(path)?;
        if !geteuid().is_root()
            || !metadata.is_file()
            || metadata.uid() != 0
            || metadata.mode() & 0o077 != 0
            || metadata.nlink() != 1
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut raw = Vec::new();
        File::open(path)?.take(4097).read_to_end(&mut raw)?;
        if raw.len() > 4096 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let config: Config = serde_json::from_slice(&raw)?;
        if config.ssh_uid == config.workload_uid
            || config.ssh_gid == config.workload_gid
            || config.enable_profiles != config.profile_policy.is_some()
            || (config.enable_profiles && !config.retain_output)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(config)
    }

    fn broker(guarded: bool) -> Result<(), Stage> {
        let config = config().map_err(|_| Stage::Configuration)?;
        if config.guarded != guarded {
            return Err(Stage::Configuration);
        }
        let node = config.node.parse().map_err(|_| Stage::Configuration)?;
        let host_key = config
            .host_key_sha256
            .parse()
            .map_err(|_| Stage::Configuration)?;
        let principal = config.principal.parse().map_err(|_| Stage::Configuration)?;
        let endpoint = PinnedEndpoint::new(node, config.address, host_key)
            .map_err(|_| Stage::Configuration)?;
        let receiver = ExecutionReceiver::new(endpoint.node().clone(), config.ssh_uid.get())
            .map_err(|_| Stage::Configuration)?;
        let membership = fs::read_to_string("/proc/self/cgroup").map_err(|_| Stage::Cgroup)?;
        let expected_membership = if config.enable_profiles {
            "0::/system.slice/gway-remote-rust-pilot.service/broker"
        } else {
            "0::/system.slice/gway-remote-rust-pilot.service"
        };
        if !membership.lines().any(|line| line == expected_membership) {
            return Err(Stage::Cgroup);
        }
        let root = CgroupRoot::open(Path::new(CGROUP)).map_err(|_| Stage::Cgroup)?;
        let path = Path::new(LEDGER);
        protected_directory(path.parent().ok_or(Stage::Ledger)?).map_err(|_| Stage::Ledger)?;
        let capacity = WriterByteBudget {
            admission_bytes: 16 * 1024 * 1024,
            database_bytes: 32 * 1024 * 1024,
            spare_bytes: NonZeroU64::new(64 * 1024 * 1024).unwrap(),
        };
        let records = NonZeroU32::new(4096).unwrap();
        let (writer, authority) = if guarded {
            let (writer, authority) =
                authority::activate(path, records, capacity).map_err(|_| Stage::Authority)?;
            (writer, Some(authority))
        } else {
            let writer = match fs::symlink_metadata(path) {
                Ok(_) => WriterSession::open_bounded(path, records, capacity),
                Err(error) if error.kind() == io::ErrorKind::NotFound && config.enable_profiles => {
                    WriterSession::create_bounded_profiled(path, records, capacity)
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    WriterSession::create_bounded(path, records, capacity)
                }
                Err(_) => return Err(Stage::Ledger),
            }
            .map_err(|_| Stage::Ledger)?;
            (writer, None)
        };
        let account = (config.workload_uid.get(), config.workload_gid.get());
        let prepare = |request: &remote_protocol::LegacyRequest| {
            let (command, seconds) = match request.operation() {
                LegacyOperation::Submit { command } => (command, LEGACY_RUNTIME_SECONDS),
                LegacyOperation::SubmitProfile { command, binding } => {
                    (command, binding.runtime_seconds())
                }
                _ => return None,
            };
            let mut shell = Command::new("/bin/sh");
            shell.args(["-c", command.as_str()]);
            Some((shell, Duration::from_secs(u64::from(seconds))))
        };
        let mut backend = if let Some(policy) = config.profile_policy {
            LinuxCanaryBackend::new_contained_profiled(
                writer, endpoint, principal, root, account, prepare, policy,
            )
        } else if config.retain_output {
            LinuxCanaryBackend::new_contained_retaining_output(
                writer, endpoint, principal, root, account, prepare,
            )
        } else {
            LinuxCanaryBackend::new_contained(writer, endpoint, principal, root, account, prepare)
        }
        .map_err(|_| Stage::Cgroup)?;

        let socket = Path::new(if guarded { GUARDED_SOCKET } else { SOCKET });
        protected_directory(socket.parent().ok_or(Stage::Socket)?).map_err(|_| Stage::Socket)?;
        // The systemd unit starts with umask 0077 and owns a fresh runtime
        // directory. Grant access only after the socket has its group.
        let listener = UnixListener::bind(socket).map_err(|_| Stage::Socket)?;
        chown(socket, None, Some(Gid::from_raw(config.ssh_gid.get())))
            .map_err(|_| Stage::Socket)?;
        fs::set_permissions(socket, fs::Permissions::from_mode(0o660))
            .map_err(|_| Stage::Socket)?;
        loop {
            // Cleanup applies to previously retained bytes even when the
            // installation has since disabled capture.
            if let Ok(_lease) = authority.as_ref().map(|gate| gate.lease()).transpose() {
                let _ = backend.reap_expired_output();
            }
            let mut fds = [PollFd::new(&listener, PollFlags::IN)];
            match poll(
                &mut fds,
                Some(&Timespec {
                    tv_sec: 30,
                    tv_nsec: 0,
                }),
            ) {
                Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                Ok(_) => {}
                Err(_) => return Err(Stage::Socket),
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    // Requests and their errors may contain private material.
                    if let Ok(_lease) = authority.as_ref().map(|gate| gate.lease()).transpose() {
                        let _ = receiver.serve_broker(stream, &mut backend);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(Stage::Socket),
            }
        }
    }

    fn guarded_relay() -> Result<(), Stage> {
        // An idle SSH session must not hold up revocation before it has
        // delivered a bounded request to the relay.
        let mut frame = Vec::new();
        io::stdin()
            .lock()
            .take(LEGACY_MAX_REQUEST_BYTES as u64 + 1)
            .read_to_end(&mut frame)
            .map_err(|_| Stage::Socket)?;
        if frame.is_empty() || frame.len() > LEGACY_MAX_REQUEST_BYTES {
            return Err(Stage::Arguments);
        }
        let _lease = authority::relay_lease().map_err(|_| Stage::Authority)?;
        relay_broker(
            Path::new(GUARDED_SOCKET),
            frame.as_slice(),
            io::stdout().lock(),
        )
        .map_err(|_| Stage::Socket)
    }

    pub fn main() -> std::process::ExitCode {
        use std::process::ExitCode;
        let result = match std::env::args_os().skip(1).collect::<Vec<_>>().as_slice() {
            [mode] if mode == "broker" => broker(false),
            [mode] if mode == "broker-guarded" => broker(true),
            [mode] if mode == "relay-guarded" => guarded_relay(),
            [mode] if mode == "relay" => {
                relay_broker(Path::new(SOCKET), io::stdin().lock(), io::stdout().lock())
                    .map_err(|_| Stage::Socket)
            }
            _ => Err(Stage::Arguments),
        };
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(stage) => {
                eprintln!("GWay Remote Rust pilot: {stage:?}");
                ExitCode::FAILURE
            }
        }
    }
}

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "linux")]
    return linux::main();
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("GWay Remote Rust pilot requires Linux");
        std::process::ExitCode::FAILURE
    }
}
