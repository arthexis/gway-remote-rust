//! Linux-only offline adapter for an authenticated custody handoff.
use super::{IMAGE_BYTES, LedgerError, legacy_snapshot_report, offline};
use fs2::FileExt;
use remote_protocol::Sha256Digest;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use time::{Date, OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

const MANIFEST_BYTES: u64 = 4096;
const REPORT_BYTES: u64 = 128 * 1024;
const SCHEMA: &str = "legacy_python_requests_v1";
const RESULT: &str = "report.json";
const PENDING: &str = ".report.pending";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunnerError {
    Custody,
    Manifest,
    Window,
    Snapshot,
    Audit,
    Busy,
    Destination,
    Conflict,
    PublicationUncertain,
}

struct Manifest {
    cutoff: OffsetDateTime,
    backup_ref: String,
    bytes: u64,
    digest: Sha256Digest,
}

impl Manifest {
    fn parse(raw: &[u8]) -> Result<Self, RunnerError> {
        let data = raw.strip_suffix(b"\n").unwrap_or(raw);
        let value: Value = serde_json::from_slice(data).map_err(|_| RunnerError::Manifest)?;
        let fields = value.as_object().ok_or(RunnerError::Manifest)?;
        // The custody adapter writes canonical compact JSON in sorted key
        // order. This also rejects duplicate keys and unknown fields.
        if fields.len() != 6
            || serde_json::to_vec(&value).map_err(|_| RunnerError::Manifest)? != data
            || value["version"] != 1
            || value["source_schema"] != SCHEMA
        {
            return Err(RunnerError::Manifest);
        }
        let cutoff = value["cutoff_utc"]
            .as_str()
            .and_then(|v| OffsetDateTime::parse(v, &Rfc3339).ok())
            .filter(|v| v.offset() == UtcOffset::UTC)
            .ok_or(RunnerError::Manifest)?;
        let bytes = value["snapshot_bytes"]
            .as_u64()
            .filter(|n| (1..=IMAGE_BYTES).contains(n))
            .ok_or(RunnerError::Manifest)?;
        let backup_ref = lower_hex(&value["backup_ref"], 32)?;
        let digest = value["snapshot_sha256"]
            .as_str()
            .and_then(|value| value.parse().ok())
            .ok_or(RunnerError::Manifest)?;
        Ok(Self {
            cutoff,
            backup_ref,
            bytes,
            digest,
        })
    }
}

fn lower_hex(value: &Value, len: usize) -> Result<String, RunnerError> {
    value
        .as_str()
        .filter(|s| {
            s.len() == len
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        .map(str::to_owned)
        .ok_or(RunnerError::Manifest)
}

fn bounded_read(file: File, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

fn trusted_metadata(metadata: &fs::Metadata, directory: bool) -> bool {
    metadata.uid() == 0
        && metadata.mode() & 0o022 == 0
        && if directory {
            metadata.is_dir()
        } else {
            metadata.is_file() && metadata.nlink() == 1
        }
}

fn custody_manifest(path: &Path) -> Result<Manifest, RunnerError> {
    if !path.is_absolute() || path.canonicalize().map_err(|_| RunnerError::Custody)? != path {
        return Err(RunnerError::Custody);
    }
    let parent = path.parent().ok_or(RunnerError::Custody)?;
    // Walk from root down, so each checked ancestor protects the next
    // lookup. OS root custody is the authentication boundary here.
    let ancestors: Vec<_> = parent.ancestors().collect();
    for ancestor in ancestors.into_iter().rev() {
        let meta = fs::symlink_metadata(ancestor).map_err(|_| RunnerError::Custody)?;
        if !trusted_metadata(&meta, true) {
            return Err(RunnerError::Custody);
        }
    }
    let meta = fs::symlink_metadata(path).map_err(|_| RunnerError::Custody)?;
    if !trusted_metadata(&meta, false) {
        return Err(RunnerError::Custody);
    }
    let file = File::open(path).map_err(|_| RunnerError::Custody)?;
    let opened = file.metadata().map_err(|_| RunnerError::Custody)?;
    if (meta.dev(), meta.ino()) != (opened.dev(), opened.ino()) || !trusted_metadata(&opened, false)
    {
        return Err(RunnerError::Custody);
    }
    Manifest::parse(&bounded_read(file, MANIFEST_BYTES).map_err(|_| RunnerError::Manifest)?)
}

fn validate_snapshot(path: &Path, manifest: &Manifest) -> Result<(), RunnerError> {
    let parent = path.parent().ok_or(RunnerError::Snapshot)?;
    let _private = private_dir(parent).map_err(|_| RunnerError::Snapshot)?;
    let n = offline::check_image(path, manifest.bytes).map_err(|_| RunnerError::Snapshot)?;
    if n != manifest.bytes {
        return Err(RunnerError::Snapshot);
    }
    let file = File::open(path).map_err(|_| RunnerError::Snapshot)?;
    let mut source = file.take(manifest.bytes + 1);
    let mut hash = Sha256::new();
    let mut buffer = [0; 16 * 1024];
    let mut read = 0;
    loop {
        let count = source
            .read(&mut buffer)
            .map_err(|_| RunnerError::Snapshot)?;
        if count == 0 {
            break;
        }
        read += count as u64;
        hash.update(&buffer[..count]);
    }
    if read != n || Sha256Digest::from_bytes(hash.finalize().into()) != manifest.digest {
        return Err(RunnerError::Snapshot);
    }
    Ok(())
}

fn private_dir(path: &Path) -> Result<File, RunnerError> {
    if !path.is_absolute() || path.canonicalize().map_err(|_| RunnerError::Destination)? != path {
        return Err(RunnerError::Destination);
    }
    let metadata = fs::symlink_metadata(path).map_err(|_| RunnerError::Destination)?;
    if !metadata.is_dir() || metadata.mode() & 0o077 != 0 {
        return Err(RunnerError::Destination);
    }
    File::open(path).map_err(|_| RunnerError::Destination)
}

fn private_file(path: &Path) -> Result<bool, RunnerError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.nlink() == 1 && meta.mode() & 0o077 == 0 => Ok(true),
        Ok(_) => Err(RunnerError::Destination),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(RunnerError::Destination),
    }
}

fn publish(dir: &Path, handle: &File, bytes: &[u8]) -> Result<(), RunnerError> {
    if bytes.len() as u64 > REPORT_BYTES {
        return Err(RunnerError::Audit);
    }
    let pending = dir.join(PENDING);
    if private_file(&pending)? {
        fs::remove_file(&pending).map_err(|_| RunnerError::Destination)?;
    }
    let result = dir.join(RESULT);
    if private_file(&result)? {
        let file = File::open(result).map_err(|_| RunnerError::Destination)?;
        let prior = bounded_read(file, REPORT_BYTES).map_err(|_| RunnerError::Destination)?;
        if prior != bytes {
            return Err(RunnerError::Conflict);
        }
        // The earlier file was synced before publication. Sync the
        // directory again if the earlier commit outcome was uncertain.
        return handle
            .sync_all()
            .map_err(|_| RunnerError::PublicationUncertain);
    }
    let mut staged = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&pending)
        .map_err(|_| RunnerError::Destination)?;
    staged
        .write_all(bytes)
        .and_then(|()| staged.sync_all())
        .map_err(|_| RunnerError::Destination)?;
    fs::rename(pending, result).map_err(|_| RunnerError::PublicationUncertain)?;
    handle
        .sync_all()
        .map_err(|_| RunnerError::PublicationUncertain)
}

fn execute(
    manifest: &Manifest,
    snapshot: &Path,
    destination: &Path,
    start: Date,
    end: Date,
) -> Result<(), RunnerError> {
    if !(1..=62).contains(&(end - start).whole_days())
        || end.midnight().assume_utc() > manifest.cutoff
    {
        return Err(RunnerError::Window);
    }
    let folder = private_dir(destination)?;
    // Linux flock on the existing directory inode also serializes retries
    // and avoids a replaceable lock-file name.
    FileExt::try_lock_exclusive(&folder).map_err(|_| RunnerError::Busy)?;
    validate_snapshot(snapshot, manifest)?;
    let aggregate =
        legacy_snapshot_report(snapshot, start, end).map_err(|failure| match failure {
            LedgerError::Capacity => RunnerError::Audit,
            _ => RunnerError::Snapshot,
        })?;
    validate_snapshot(snapshot, manifest)?;
    let cutoff = manifest
        .cutoff
        .format(&Rfc3339)
        .map_err(|_| RunnerError::Manifest)?;
    let mut bytes = serde_json::to_vec(&json!({
        "schema": 1,
        "source_schema": SCHEMA,
        "backup_ref": manifest.backup_ref,
        "verified_cutoff_utc": cutoff,
        "audit": aggregate,
    }))
    .map_err(|_| RunnerError::Audit)?;
    bytes.push(b'\n');
    publish(destination, &folder, &bytes)
}

/// Consume the official custody adapter's local handoff. The approved job
/// supplies fixed paths and a dedicated private destination out of band.
pub fn run_offline_job(
    manifest: &Path,
    snapshot: &Path,
    destination: &Path,
    start: Date,
    end: Date,
) -> Result<(), RunnerError> {
    let manifest = custody_manifest(manifest)?;
    execute(&manifest, snapshot, destination, start, end)
}

#[cfg(test)]
mod tests;
