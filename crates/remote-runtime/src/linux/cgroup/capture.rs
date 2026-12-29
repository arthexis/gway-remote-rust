use super::*;
use std::os::fd::AsFd;

pub const STREAM_LIMIT: usize = 24 * 1024;

/// Bounded private prefix of each stream. Contents are never Debug data.
pub struct CapturedOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub truncated: bool,
}

pub(super) struct Capture {
    stop: Cancel,
    stdout: Option<std::thread::JoinHandle<io::Result<Prefix>>>,
    stderr: Option<std::thread::JoinHandle<io::Result<Prefix>>>,
}

impl Capture {
    pub(super) fn start(stdout: ChildStdout, stderr: ChildStderr) -> io::Result<Self> {
        let mut capture = Self {
            stop: Cancel::new()?,
            stdout: None,
            stderr: None,
        };
        capture.stdout = Some(reader(stdout, STREAM_LIMIT + 1, capture.stop.clone())?);
        capture.stderr = Some(reader(stderr, STREAM_LIMIT, capture.stop.clone())?);
        Ok(capture)
    }

    pub(super) fn finish(mut self) -> io::Result<Option<CapturedOutput>> {
        self.stop.request()?;
        let mut stdout = join(self.stdout.take())?;
        if stdout.bytes.first() != Some(&b'1') {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let Ok(stderr) = join(self.stderr.take()) else {
            return Ok(None);
        };
        stdout.bytes.remove(0);
        Ok(Some(CapturedOutput {
            stdout: stdout.bytes,
            stderr: stderr.bytes,
            truncated: stdout.truncated || stderr.truncated,
        }))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.stop.request();
        for reader in [&mut self.stdout, &mut self.stderr] {
            if let Some(reader) = reader.take() {
                let _ = reader.join();
            }
        }
    }
}

fn join(reader: Option<std::thread::JoinHandle<io::Result<Prefix>>>) -> io::Result<Prefix> {
    reader
        .ok_or(io::ErrorKind::InvalidData)?
        .join()
        .map_err(|_| io::ErrorKind::InvalidData)?
}

struct Prefix {
    bytes: Vec<u8>,
    truncated: bool,
}

fn reader(
    mut input: impl AsFd + Read + Send + 'static,
    limit: usize,
    stop: Cancel,
) -> io::Result<std::thread::JoinHandle<io::Result<Prefix>>> {
    use rustix::fs::{fcntl_getfl, fcntl_setfl};
    fcntl_setfl(&input, fcntl_getfl(&input)? | OFlags::NONBLOCK)?;
    std::thread::Builder::new()
        .name("gway-output-drain".into())
        .spawn(move || {
            let mut prefix = Prefix {
                bytes: Vec::new(),
                truncated: false,
            };
            let mut buffer = [0; 4096];
            let mut stopping = false;
            loop {
                if !stopping {
                    let mut fds = [
                        PollFd::new(&*stop.0, PollFlags::IN),
                        PollFd::new(&input, PollFlags::IN),
                    ];
                    match poll(&mut fds, None) {
                        Ok(_) => stopping = fds[0].revents().contains(PollFlags::IN),
                        Err(Errno::INTR) => continue,
                        Err(error) => return Err(error.into()),
                    }
                }
                match input.read(&mut buffer) {
                    Ok(0) => return Ok(prefix),
                    Ok(count) => {
                        let keep = count.min(limit - prefix.bytes.len());
                        prefix.bytes.extend_from_slice(&buffer[..keep]);
                        prefix.truncated |= keep < count;
                        if stopping && prefix.truncated {
                            return Ok(prefix);
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if stopping {
                            return Ok(prefix);
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                }
            }
        })
}
