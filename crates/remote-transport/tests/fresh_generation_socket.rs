#![cfg(target_os = "linux")]

use rustix::{net::sockopt::socket_peercred, process::geteuid};
use std::{
    fs,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::{
        fs::DirBuilderExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const SOCKET: &str = "GWAY_FRESH_GENERATION_LAB_SOCKET";
const FRAME: &str = "GWAY_FRESH_GENERATION_LAB_FRAME";
const HOLD: &str = "GWAY_FRESH_GENERATION_LAB_HOLD";
const NEW: &str = "fresh/22222222222222222222222222222222";
const OLD: &str = "11111111111111111111111111111111";
const TIMEOUT: Duration = Duration::from_secs(8);

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn launch(socket: &Path, frame: &str, hold: bool) -> Process {
    Process(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "generation_relay_helper"])
            .env(SOCKET, socket)
            .env(FRAME, frame)
            .env(HOLD, if hold { "yes" } else { "no" })
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

#[test]
fn generation_relay_helper() {
    let Some(socket) = std::env::var_os(SOCKET) else {
        return;
    };
    let mut stream = UnixStream::connect(socket).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream
        .write_all(std::env::var(FRAME).unwrap().as_bytes())
        .unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut reply = [0; 1];
    stream.read_exact(&mut reply).unwrap();
    if std::env::var(HOLD).unwrap() == "yes" {
        let _ = io::stdin().read(&mut [0; 1]).unwrap();
    }
}

fn handle(listener: &UnixListener, admitted_pid: Option<u32>) -> bool {
    let deadline = Instant::now() + TIMEOUT;
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => panic!("lab socket: {err}"),
        }
    };
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    let peer = socket_peercred(&stream).unwrap();
    let mut frame = Vec::new();
    (&mut stream).take(97).read_to_end(&mut frame).unwrap();
    let accepted = peer.uid == geteuid()
        && u32::try_from(peer.pid.as_raw_pid()).ok() == admitted_pid
        && frame == NEW.as_bytes();
    stream
        .write_all(if accepted { b"Y" } else { b"N" })
        .unwrap();
    accepted
}

#[test]
fn process_socket_does_not_fall_back_to_old_route_or_accept_direct_peer() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let temp =
        Temporary(std::env::temp_dir().join(format!("gway-gen-{}-{stamp}", std::process::id())));
    fs::DirBuilder::new().mode(0o700).create(&temp.0).unwrap();
    let old = temp.0.join("old.sock");
    let new = temp.0.join("new.sock");
    let old_listener = UnixListener::bind(&old).unwrap();
    old_listener.set_nonblocking(true).unwrap();
    let mut pending = launch(&old, OLD, true);
    assert!(!handle(&old_listener, None));
    drop(old_listener);
    fs::remove_file(&old).unwrap();

    let listener = UnixListener::bind(&new).unwrap();
    listener.set_nonblocking(true).unwrap();
    assert!(pending.0.try_wait().unwrap().is_none());
    let mut early = launch(&new, NEW, false);
    assert!(!handle(&listener, None));
    assert!(early.0.wait().unwrap().success());
    pending.0.kill().unwrap();
    assert!(!pending.0.wait().unwrap().success());

    // Keep the authenticated fixture process alive so the OS cannot reuse
    // its PID for the direct connection. Real deployment binds the peer
    // to a dedicated relay UID and authenticated enrollment instead.
    let mut current = launch(&new, NEW, true);
    let trusted = current.0.id();
    assert!(handle(&listener, Some(trusted)));
    let mut direct = launch(&new, NEW, false);
    assert!(!handle(&listener, Some(trusted)));
    assert!(direct.0.wait().unwrap().success());
    let mut stale = launch(&new, OLD, false);
    assert!(!handle(&listener, Some(stale.0.id())));
    assert!(stale.0.wait().unwrap().success());

    drop(current.0.stdin.take());
    assert!(current.0.wait().unwrap().success());
    drop(listener);
    fs::remove_file(&new).unwrap();
    assert!(UnixStream::connect(&old).is_err());
    assert!(UnixStream::connect(&new).is_err());

    let restarted = UnixListener::bind(&new).unwrap();
    restarted.set_nonblocking(true).unwrap();
    let mut closed = launch(&new, NEW, false);
    assert!(!handle(&restarted, None));
    assert!(closed.0.wait().unwrap().success());
    assert!(UnixStream::connect(&old).is_err());
}
