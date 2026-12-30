//! The pilot's opt-in durable activation authority. The owning installer
//! provisions a separately retained mount and coordinates revocation with
//! this lock. Neither the broker nor relay can mint an activation record.
use remote_ledger::{WriterByteBudget, WriterContinuity, WriterSession};
use remote_protocol::{RequestId, Sha256Digest};
use serde::Deserialize;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    num::NonZeroU32,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub(super) const DIRECTORY: &str = "/var/lib/gway-remote-rust-continuity";

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Activation {
    version: u8,
    generation: RequestId,
    ledger_id: RequestId,
    image_sha256: Sha256Digest,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct StorageIdentity(u64, u64);

impl StorageIdentity {
    fn of(metadata: &fs::Metadata) -> Self {
        Self(metadata.dev(), metadata.ino())
    }
}

pub(super) struct ActiveAuthority {
    activation: Activation,
    directory: StorageIdentity,
    slot: StorageIdentity,
}

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn protected_file(path: &Path) -> io::Result<File> {
    let declared = fs::symlink_metadata(path)?;
    if !declared.is_file() {
        return Err(denied());
    }
    let file = File::open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file()
        || opened.uid() != 0
        || opened.mode() & 0o027 != 0
        || opened.nlink() != 1
        || StorageIdentity::of(&declared) != StorageIdentity::of(&opened)
    {
        return Err(denied());
    }
    Ok(file)
}

fn read_activation() -> io::Result<Activation> {
    let mut bytes = Vec::new();
    protected_file(&Path::new(DIRECTORY).join("activation.json"))?
        .take(4097)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 4096 {
        return Err(denied());
    }
    let activation: Activation = serde_json::from_slice(&bytes)?;
    if activation.version != 1 {
        return Err(denied());
    }
    Ok(activation)
}

fn marker(name: &str, activation: Activation) -> PathBuf {
    Path::new(DIRECTORY).join(format!("{name}-{}", activation.generation))
}

fn absent(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(denied()),
        Err(error) => Err(error),
    }
}

fn locked(exclusive: bool) -> io::Result<(File, StorageIdentity, StorageIdentity)> {
    let directory = Path::new(DIRECTORY);
    super::linux::protected_directory(directory)?;
    let identity = StorageIdentity::of(&fs::symlink_metadata(directory)?);
    let path = directory.join("fence.lock");
    let lock = protected_file(&path)?;
    if exclusive {
        lock.try_lock().map_err(|_| denied())?;
    } else {
        lock.try_lock_shared().map_err(|_| denied())?;
    }
    let slot = StorageIdentity::of(&lock.metadata()?);
    if StorageIdentity::of(&fs::symlink_metadata(directory)?) != identity
        || StorageIdentity::of(&fs::symlink_metadata(&path)?) != slot
    {
        return Err(denied());
    }
    Ok((lock, identity, slot))
}

pub(super) fn activate(
    path: &Path,
    records: NonZeroU32,
    budget: WriterByteBudget,
) -> io::Result<(WriterSession, ActiveAuthority)> {
    let (lock, directory, slot) = locked(true)?;
    if fs::symlink_metadata(path)?.dev() == directory.0 {
        return Err(denied());
    }
    let activation = read_activation()?;
    let spent_path = marker("spent", activation);
    absent(&spent_path)?;
    absent(&marker("revoked", activation))?;
    let writer = WriterSession::open_bounded_with_continuity(
        path,
        records,
        budget,
        WriterContinuity {
            ledger_id: activation.ledger_id,
            image_sha256: activation.image_sha256,
        },
    )
    .map_err(|_| denied())?;
    // A partial marker is also spent. Never unlink it on any error.
    let mut spent = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o640)
        .open(spent_path)?;
    spent.write_all(b"spent\n")?;
    spent.set_permissions(fs::Permissions::from_mode(0o640))?;
    spent.sync_all()?;
    File::open(DIRECTORY)?.sync_all()?;
    drop(lock);
    Ok((
        writer,
        ActiveAuthority {
            activation,
            directory,
            slot,
        },
    ))
}

fn leased() -> io::Result<(File, ActiveAuthority)> {
    let (lock, directory, slot) = locked(false)?;
    let activation = read_activation()?;
    absent(&marker("revoked", activation))?;
    let mut bytes = Vec::new();
    protected_file(&marker("spent", activation))?
        .take(7)
        .read_to_end(&mut bytes)?;
    if bytes != b"spent\n" {
        return Err(denied());
    }
    Ok((
        lock,
        ActiveAuthority {
            activation,
            directory,
            slot,
        },
    ))
}

impl ActiveAuthority {
    pub(super) fn lease(&self) -> io::Result<File> {
        let (lock, current) = leased()?;
        if self.activation != current.activation
            || self.directory != current.directory
            || self.slot != current.slot
        {
            return Err(denied());
        }
        Ok(lock)
    }
}

pub(super) fn relay_lease() -> io::Result<File> {
    leased().map(|(lock, _)| lock)
}
