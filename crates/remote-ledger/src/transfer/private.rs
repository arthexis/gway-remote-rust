//! Private artifact staging and durable quota charges in an operator-owned directory.

use super::{
    MAX_CHUNK_BYTES, MAX_TRANSFER_LIFETIME, PrivateTransferSink, QuotaError, QuotaLimit,
    QuotaUsage, TransferError, TransferIdentity, TransferQuotas, TransferReservation,
    TransferStage,
};
use remote_protocol::{RequestId, Sha256Digest};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Weak, mpsc},
    thread,
    time::{Duration, Instant},
};

const MAX_RESERVATIONS: u32 = 128;
const MANIFEST_BYTES: u64 = 256;
const LOCK: &str = ".transfer.lock";

#[derive(Debug)]
pub enum PrivateTransferError {
    Storage(io::Error),
    Quota(QuotaError),
    Stage(TransferError),
    IdentityMismatch,
    Active,
}

impl From<io::Error> for PrivateTransferError {
    fn from(error: io::Error) -> Self {
        Self::Storage(error)
    }
}

/// Exact storage charge to present when cleaning a private stage.
/// Clone the key when scheduling cleanup. The store matches the persisted
/// generation even if the same request ID has since been admitted again.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrivateTransferKey {
    identity: TransferIdentity,
    generation: RequestId,
}

impl PrivateTransferKey {
    pub fn identity(&self) -> &TransferIdentity {
        &self.identity
    }
}

struct StoredReservation {
    key: PrivateTransferKey,
    quota: TransferReservation,
}

/// The install operator must keep this dedicated directory and its ancestors
/// stable and protected. One process owns the lease, including any surviving
/// I/O worker. Reopening reconstructs charges, never a resumable transfer.
pub struct PrivateTransferStore {
    directory: PathBuf,
    lease: Arc<File>,
    quota: TransferQuotas,
    reservations: BTreeMap<RequestId, StoredReservation>,
    workers: BTreeMap<RequestId, Weak<()>>,
    uncertain: bool,
}

impl PrivateTransferStore {
    pub fn open(
        directory: &Path,
        aggregate: QuotaLimit,
        per_principal: QuotaLimit,
    ) -> Result<Self, PrivateTransferError> {
        if aggregate.transfers.get() > MAX_RESERVATIONS
            || !directory.is_absolute()
            || fs::canonicalize(directory)? != directory
        {
            return Err(invalid().into());
        }
        let metadata = fs::symlink_metadata(directory)?;
        if !metadata.is_dir() || metadata.mode() & 0o7777 != 0o700 {
            return Err(invalid().into());
        }

        let lock = directory.join(LOCK);
        let lease = match create_private(&lock) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                validate_file(&fs::symlink_metadata(&lock)?, metadata.uid(), 0)?;
                OpenOptions::new().read(true).write(true).open(&lock)?
            }
            Err(error) => return Err(error.into()),
        };
        validate_file(&lease.metadata()?, metadata.uid(), 0)?;
        lease.try_lock().map_err(io::Error::from)?;

        let mut store = Self {
            directory: directory.to_path_buf(),
            lease: Arc::new(lease),
            quota: TransferQuotas::new(aggregate, per_principal),
            reservations: BTreeMap::new(),
            workers: BTreeMap::new(),
            uncertain: false,
        };
        store.rebuild(metadata.uid())?;
        Ok(store)
    }

    pub fn usage(&self) -> QuotaUsage {
        self.quota.usage()
    }

    /// Inventory for the trusted maintenance owner after a reopen. Keep the
    /// observed key with the cleanup work it identifies.
    pub fn reservations(&self) -> impl Iterator<Item = &PrivateTransferKey> {
        self.reservations.values().map(|entry| &entry.key)
    }

    pub fn begin(
        &mut self,
        identity: TransferIdentity,
        bytes: u64,
        digest: Sha256Digest,
        lifetime: Duration,
    ) -> Result<(TransferStage<PrivateFileSink>, PrivateTransferKey), PrivateTransferError> {
        self.require_consistent()?;
        if lifetime.is_zero() || lifetime > MAX_TRANSFER_LIFETIME {
            return Err(PrivateTransferError::Stage(TransferError::InvalidBounds));
        }

        let key = PrivateTransferKey {
            generation: RequestId::generate()
                .map_err(|_| PrivateTransferError::Quota(QuotaError::Unavailable))?,
            identity: identity.clone(),
        };
        let quota = self
            .quota
            .reserve(identity.clone(), bytes)
            .map_err(PrivateTransferError::Quota)?;
        self.reservations.insert(
            identity.id,
            StoredReservation {
                key: key.clone(),
                quota,
            },
        );
        self.uncertain = true;
        let mut manifest = create_private(&self.path(identity.id, "reserve"))?;
        manifest.write_all(encode(&key, bytes).as_bytes())?;
        manifest.sync_all()?;
        File::open(&self.directory)?.sync_all()?;
        self.uncertain = false;

        let path = self.path(identity.id, "partial");
        let file = create_private(&path)?;
        let ticket = Arc::new(());
        self.workers.insert(identity.id, Arc::downgrade(&ticket));
        let sink = PrivateFileSink::start(file, path, bytes, Arc::clone(&self.lease), ticket)?;
        let stage = TransferStage::new(sink, identity, bytes, digest, lifetime)
            .map_err(PrivateTransferError::Stage)?;
        Ok((stage, key))
    }

    /// The authorized owner may discard the exact stage after its worker
    /// exits. Payload deletion reaches disk before the charge is released.
    pub fn reap(&mut self, key: &PrivateTransferKey) -> Result<(), PrivateTransferError> {
        self.require_consistent()?;
        let identity = &key.identity;
        let reservation = self
            .reservations
            .get(&identity.id)
            .filter(|entry| entry.key.identity == *identity)
            .ok_or(PrivateTransferError::IdentityMismatch)?;
        if reservation.key.generation != key.generation {
            return Err(PrivateTransferError::Quota(QuotaError::StaleReservation));
        }
        if self
            .workers
            .get(&identity.id)
            .and_then(Weak::upgrade)
            .is_some()
        {
            return Err(PrivateTransferError::Active);
        }

        self.uncertain = true;
        remove_partial(&self.path(identity.id, "partial"))?;
        fs::remove_file(self.path(identity.id, "reserve"))?;
        File::open(&self.directory)?.sync_all()?;
        self.quota
            .release_cleaned(&reservation.quota)
            .map_err(PrivateTransferError::Quota)?;
        self.reservations.remove(&identity.id);
        self.workers.remove(&identity.id);
        self.uncertain = false;
        Ok(())
    }

    fn rebuild(&mut self, uid: u32) -> Result<(), PrivateTransferError> {
        let mut partials = BTreeSet::new();
        for (index, entry) in fs::read_dir(&self.directory)?.enumerate() {
            if index > 2 * MAX_RESERVATIONS as usize {
                return Err(invalid().into());
            }
            let entry = entry?;
            let name = entry.file_name().into_string().map_err(|_| invalid())?;
            if name == LOCK {
                continue;
            }
            let (id, extension) = name.split_once('.').ok_or_else(invalid)?;
            let request: RequestId = id.parse().map_err(|_| invalid())?;
            if request.to_string() != id {
                return Err(invalid().into());
            }

            match extension {
                "reserve" => {
                    validate_file(&fs::symlink_metadata(entry.path())?, uid, MANIFEST_BYTES)?;
                    let (key, bytes) = decode(request, &entry.path())?;
                    let quota = self
                        .quota
                        .reserve(key.identity.clone(), bytes)
                        .map_err(PrivateTransferError::Quota)?;
                    self.reservations
                        .insert(request, StoredReservation { key, quota });
                }
                "partial" => {
                    partials.insert(request);
                }
                _ => return Err(invalid().into()),
            }
        }
        for request in partials {
            let reservation = self.reservations.get(&request).ok_or_else(invalid)?;
            let metadata = fs::symlink_metadata(self.path(request, "partial"))?;
            validate_file(&metadata, uid, reservation.quota.bytes())?;
        }
        Ok(())
    }

    fn path(&self, id: RequestId, extension: &str) -> PathBuf {
        self.directory.join(format!("{id}.{extension}"))
    }

    fn require_consistent(&self) -> io::Result<()> {
        if self.uncertain {
            return Err(io::Error::other(
                "artifact reservation update requires reopening",
            ));
        }
        Ok(())
    }
}

fn create_private(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

fn validate_file(metadata: &Metadata, uid: u32, maximum: u64) -> io::Result<()> {
    if !metadata.is_file()
        || metadata.uid() != uid
        || metadata.mode() & 0o7777 != 0o600
        || metadata.nlink() != 1
        || metadata.len() > maximum
    {
        return Err(invalid());
    }
    Ok(())
}

fn encode(key: &PrivateTransferKey, bytes: u64) -> String {
    format!(
        "2 {} {} {} {bytes}\n",
        key.identity.principal, key.identity.node, key.generation
    )
}

fn decode(id: RequestId, path: &Path) -> io::Result<(PrivateTransferKey, u64)> {
    let mut record = String::new();
    File::open(path)?
        .take(MANIFEST_BYTES + 1)
        .read_to_string(&mut record)?;
    let mut fields = record.split_ascii_whitespace();
    if fields.next() != Some("2") {
        return Err(invalid());
    }
    let principal = fields
        .next()
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    let node = fields
        .next()
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    let generation = fields
        .next()
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    let bytes = fields
        .next()
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    let identity = TransferIdentity {
        principal,
        node,
        id,
    };
    let key = PrivateTransferKey {
        identity,
        generation,
    };
    if encode(&key, bytes) != record {
        return Err(invalid());
    }
    Ok((key, bytes))
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid private artifact spool")
}

fn remove_partial(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    File::open(path.parent().ok_or_else(invalid)?)?.sync_all()
}

enum Operation {
    Write(Vec<u8>),
    Seal,
    Discard,
}

struct Command {
    operation: Operation,
    deadline: Instant,
    reply: mpsc::Sender<io::Result<()>>,
}

/// A blocked filesystem syscall can outlive the caller's deadline. Its worker
/// retains the private directory lease and the reservation until it exits.
pub struct PrivateFileSink {
    commands: mpsc::SyncSender<Command>,
}

impl PrivateFileSink {
    fn start(
        file: File,
        path: PathBuf,
        bytes: u64,
        lease: Arc<File>,
        ticket: Arc<()>,
    ) -> io::Result<Self> {
        let (commands, receiver) = mpsc::sync_channel::<Command>(1);
        thread::Builder::new()
            .name("artifact-stage".into())
            .spawn(move || {
                let mut file = Some(file);
                let mut remaining = bytes;
                let mut sealed = false;
                for command in receiver {
                    let result = if Instant::now() >= command.deadline {
                        Err(deadline_error())
                    } else {
                        match command.operation {
                            Operation::Write(chunk) => match &mut file {
                                Some(file) if !sealed && chunk.len() as u64 <= remaining => {
                                    remaining -= chunk.len() as u64;
                                    file.write_all(&chunk)
                                }
                                _ => Err(invalid()),
                            },
                            Operation::Seal => {
                                sealed = true;
                                file.as_ref().ok_or_else(invalid).and_then(File::sync_all)
                            }
                            Operation::Discard => {
                                drop(file.take());
                                remove_partial(&path)
                            }
                        }
                    };
                    let _ = command.reply.send(result);
                }
                drop(file);
                drop(lease);
                drop(ticket);
            })?;
        Ok(Self { commands })
    }

    fn run(&self, operation: Operation, deadline: Instant) -> io::Result<()> {
        if Instant::now() >= deadline {
            return Err(deadline_error());
        }
        let (reply, result) = mpsc::channel();
        self.commands
            .try_send(Command {
                operation,
                deadline,
                reply,
            })
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => deadline_error(),
                mpsc::TrySendError::Disconnected(_) => io::Error::other("artifact worker stopped"),
            })?;
        let outcome = result
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => deadline_error(),
                mpsc::RecvTimeoutError::Disconnected => io::Error::other("artifact worker stopped"),
            })?;
        if Instant::now() >= deadline {
            return Err(deadline_error());
        }
        outcome
    }
}

impl PrivateTransferSink for PrivateFileSink {
    fn write_before(&mut self, chunk: &[u8], deadline: Instant) -> io::Result<()> {
        if chunk.len() > MAX_CHUNK_BYTES {
            return Err(invalid());
        }
        self.run(Operation::Write(chunk.to_vec()), deadline)
    }

    fn flush_before(&mut self, deadline: Instant) -> io::Result<()> {
        self.run(Operation::Seal, deadline)
    }

    fn discard_before(&mut self, deadline: Instant) -> io::Result<()> {
        self.run(Operation::Discard, deadline)
    }
}

fn deadline_error() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "private artifact I/O deadline")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{os::unix::fs::DirBuilderExt, thread};

    fn limit(transfers: u32, bytes: u64) -> QuotaLimit {
        QuotaLimit {
            transfers: transfers.try_into().unwrap(),
            bytes: bytes.try_into().unwrap(),
        }
    }

    fn identity(number: u8) -> TransferIdentity {
        TransferIdentity {
            principal: "01".repeat(12).parse().unwrap(),
            node: "gway-880032".parse().unwrap(),
            id: RequestId::from_bytes([number; 16]),
        }
    }

    fn digest(payload: &[u8]) -> Sha256Digest {
        Sha256Digest::from_bytes(Sha256::digest(payload).into())
    }

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = fs::canonicalize(std::env::temp_dir())
                .unwrap()
                .join(format!("artifact-spool-{}", RequestId::generate().unwrap()));
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }

        fn open(&self) -> Result<PrivateTransferStore, PrivateTransferError> {
            PrivateTransferStore::open(&self.0, limit(2, 8), limit(1, 8))
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn real_file_is_private_sealed_and_charged_across_reopen() {
        let fixture = Fixture::new();
        let owner = identity(1);
        let mut store = fixture.open().unwrap();
        let (mut stage, key) = store
            .begin(owner.clone(), 3, digest(b"abc"), MAX_TRANSFER_LIFETIME)
            .unwrap();
        assert_eq!(stage.write_chunk(&owner, 0, b"abc"), Ok(3));
        assert!(matches!(
            store.reap(&key),
            Err(PrivateTransferError::Active)
        ));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut sealed = stage.finish(&owner).unwrap();
        assert!(sealed.write_before(b"x", deadline).is_err());
        let partial = store.path(owner.id, "partial");
        assert_eq!(fs::read(&partial).unwrap(), b"abc");
        assert_eq!(fs::metadata(&partial).unwrap().mode() & 0o777, 0o600);
        drop(store);
        assert!(fixture.open().is_err());
        drop(sealed);
        let mut reopened = loop {
            if let Ok(store) = fixture.open() {
                break store;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(
            reopened.usage(),
            QuotaUsage {
                transfers: 1,
                bytes: 3
            }
        );
        assert!(matches!(
            reopened.begin(identity(2), 1, digest(b"x"), MAX_TRANSFER_LIFETIME),
            Err(PrivateTransferError::Quota(QuotaError::PrincipalLimit))
        ));
        assert_eq!(reopened.reservations().next(), Some(&key));
        let mut other_owner = key.clone();
        other_owner.identity.node = "gway-880033".parse().unwrap();
        assert!(matches!(
            reopened.reap(&other_owner),
            Err(PrivateTransferError::IdentityMismatch)
        ));
        reopened.reap(&key).unwrap();
        assert!(!partial.exists());
        assert_eq!(reopened.usage(), QuotaUsage::default());
        drop(reopened);
        assert_eq!(fixture.open().unwrap().usage(), QuotaUsage::default());
    }

    #[test]
    fn stale_cleanup_cannot_remove_reused_identity_after_reopen() {
        let fixture = Fixture::new();
        let owner = identity(1);
        let mut store = fixture.open().unwrap();
        let (mut stage, old_key) = store
            .begin(owner.clone(), 0, digest(b""), MAX_TRANSFER_LIFETIME)
            .unwrap();
        drop(stage.finish(&owner).unwrap());
        let worker = store.workers[&owner.id].clone();
        wait_for_worker_exit(&worker);
        store.reap(&old_key).unwrap();

        let (mut stage, new_key) = store
            .begin(owner.clone(), 3, digest(b"new"), MAX_TRANSFER_LIFETIME)
            .unwrap();
        assert_eq!(stage.write_chunk(&owner, 0, b"new"), Ok(3));
        drop(stage.finish(&owner).unwrap());
        let worker = store.workers[&owner.id].clone();
        let partial = store.path(owner.id, "partial");
        drop(store);
        wait_for_worker_exit(&worker);

        let mut store = fixture.open().unwrap();
        assert_eq!(old_key.identity(), new_key.identity());
        assert_ne!(old_key, new_key);
        assert_eq!(store.reservations().next(), Some(&new_key));
        assert!(matches!(
            store.reap(&old_key),
            Err(PrivateTransferError::Quota(QuotaError::StaleReservation))
        ));
        assert_eq!(fs::read(&partial).unwrap(), b"new");
        assert_eq!(
            store.usage(),
            QuotaUsage {
                transfers: 1,
                bytes: 3
            }
        );
        store.reap(&new_key).unwrap();
        assert!(!partial.exists());
        assert_eq!(store.usage(), QuotaUsage::default());
    }

    fn wait_for_worker_exit(worker: &Weak<()>) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while worker.upgrade().is_some() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn interrupted_metadata_and_orphan_payload_fail_closed() {
        let fixture = Fixture::new();
        let store = fixture.open().unwrap();
        let reserved = store.path(identity(1).id, "reserve");
        let partial = store.path(identity(2).id, "partial");
        drop(store);
        create_private(&reserved).unwrap();
        assert!(fixture.open().is_err());
        fs::remove_file(reserved).unwrap();
        create_private(&partial).unwrap();
        assert!(fixture.open().is_err());
    }
}
