//! Offline artifact evidence for the installed Linux provider entrypoint.
use remote_protocol::Sha256Digest;
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    ffi::OsString,
    fs::{self, File, Metadata},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

const MAX_ARTIFACT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_LINKS: usize = 8;
const MAX_COMPONENTS: usize = 128;

#[derive(PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    length: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl From<Metadata> for Stamp {
    fn from(m: Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            mode: m.mode(),
            uid: m.uid(),
            gid: m.gid(),
            length: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        }
    }
}

#[derive(PartialEq, Eq)]
struct Resolved {
    path: PathBuf,
    evidence: Vec<(PathBuf, Stamp)>,
}

fn refused() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn resolve(path: &Path) -> io::Result<Resolved> {
    let mut current = PathBuf::from("/");
    let root = fs::symlink_metadata(&current)?;
    if path.is_relative() || root.uid() != 0 || root.mode() & 0o022 != 0 {
        return Err(refused());
    }
    let mut evidence = vec![(current.clone(), root.into())];
    let mut pending = components(path)?;
    let (mut links, mut visited) = (0, 0);
    while let Some(part) = pending.pop_front() {
        visited += 1;
        if visited > MAX_COMPONENTS {
            return Err(refused());
        }
        if part == ".." {
            if !current.pop() {
                return Err(refused());
            }
            continue;
        }
        let candidate = current.join(&part);
        let m = fs::symlink_metadata(&candidate)?;
        if m.uid() != 0 {
            return Err(refused());
        }
        if m.is_symlink() {
            links += 1;
            if links > MAX_LINKS || (!pending.is_empty() && part != "current") {
                return Err(refused());
            }
            evidence.push((candidate.clone(), m.into()));
            let target = fs::read_link(candidate)?;
            if target.is_absolute() {
                current = PathBuf::from("/");
            }
            let mut next = components(&target)?;
            next.append(&mut pending);
            pending = next;
            continue;
        }
        if m.mode() & 0o022 != 0 {
            return Err(refused());
        }
        if pending.is_empty() {
            if !m.is_file()
                || m.mode() & 0o111 == 0
                || m.mode() & 0o6000 != 0
                || !(1..=MAX_ARTIFACT_BYTES).contains(&m.len())
            {
                return Err(refused());
            }
        } else if !m.is_dir() {
            return Err(refused());
        }
        evidence.push((candidate.clone(), m.into()));
        current = candidate;
    }
    if current == Path::new("/") {
        return Err(refused());
    }
    Ok(Resolved {
        path: current,
        evidence,
    })
}

fn components(path: &Path) -> io::Result<VecDeque<OsString>> {
    path.components()
        .filter_map(|part| match part {
            Component::RootDir | Component::CurDir => None,
            Component::ParentDir => Some(Ok(OsString::from(".."))),
            Component::Normal(name) => Some(Ok(name.to_owned())),
            Component::Prefix(_) => Some(Err(refused())),
        })
        .collect()
}

pub fn verify(executable: &str, expected: Sha256Digest) -> io::Result<String> {
    let entry = Path::new(executable);
    let before = resolve(entry)?;
    let (_, stamp) = before.evidence.last().ok_or_else(refused)?;
    if !before.path.is_absolute() {
        return Err(refused());
    }
    let descriptor = rustix::fs::open(
        &before.path,
        rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::NONBLOCK
            | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )?;
    let file = File::from(descriptor);
    let opened = file.metadata()?;
    if !opened.is_file() || Stamp::from(opened) != *stamp {
        return Err(refused());
    }
    let mut source = (&file).take(stamp.length + 1);
    let mut hash = Sha256::new();
    let mut buffer = [0; 16 * 1024];
    let mut bytes = 0;
    loop {
        let count = source.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        hash.update(&buffer[..count]);
    }
    if bytes != stamp.length
        || Stamp::from(file.metadata()?) != *stamp
        || Sha256Digest::from_bytes(hash.finalize().into()) != expected
        || resolve(entry)? != before
    {
        return Err(refused());
    }
    let resolved = before.path.to_str().ok_or_else(refused)?;
    Ok(serde_json::json!({
        "resolved_executable": resolved,
        "device": stamp.dev,
        "inode": stamp.ino,
        "mode": stamp.mode,
        "modified": stamp.modified,
        "changed": stamp.changed,
    })
    .to_string())
}
