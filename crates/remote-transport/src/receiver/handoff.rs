//! Local EOF-delimited legacy frames, authenticated by Linux peer credentials.
use remote_protocol::{LEGACY_MAX_REQUEST_BYTES, MAX_LEGACY_REPLY_BYTES};
use rustix::{net::sockopt::socket_peercred, process::geteuid};
use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::Path,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub(super) struct TimedStream<'a> {
    stream: &'a UnixStream,
    deadline: Instant,
}

impl<'a> TimedStream<'a> {
    pub(super) fn new(stream: &'a UnixStream) -> Self {
        Self {
            stream,
            deadline: Instant::now() + Duration::from_secs(5),
        }
    }

    fn remaining(self) -> io::Result<Duration> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(remaining)
    }
}

impl Read for TimedStream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(buf)
    }
}

impl Write for TimedStream<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// The forced-command process transports one frame to the verified root
/// broker. Nothing from SSH_ORIGINAL_COMMAND participates in this handoff.
pub fn relay_broker(path: &Path, input: impl Read, mut output: impl Write) -> io::Result<()> {
    if geteuid().is_root() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let stream = UnixStream::connect(path)?;
    if !socket_peercred(&stream)?.uid.is_root() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut raw = Vec::new();
    input
        .take(LEGACY_MAX_REQUEST_BYTES as u64 + 1)
        .read_to_end(&mut raw)?;
    if raw.is_empty() || raw.len() > LEGACY_MAX_REQUEST_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut channel = TimedStream::new(&stream);
    channel.write_all(&raw)?;
    stream.shutdown(Shutdown::Write)?;
    raw.clear();
    channel
        .take(MAX_LEGACY_REPLY_BYTES as u64 + 1)
        .read_to_end(&mut raw)?;
    if raw.is_empty() || raw.len() > MAX_LEGACY_REPLY_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    output.write_all(&raw)?;
    output.flush()
}
