//! Linux-only offline adapter for an authenticated custody handoff.
use super::{IMAGE_BYTES, LedgerError, legacy_snapshot_report_scoped, offline};
use fs2::FileExt;
use remote_protocol::Sha256Digest;
use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags, RenameFlags, openat, renameat_with, statat},
    io::Errno,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};
use time::{Date, OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

mod approval;
pub use approval::run_approved_offline_job;

const MANIFEST_BYTES: u64 = 4096;
const REPORT_BYTES: u64 = 128 * 1024;
const SCHEMA: &str = "legacy_python_requests_v1";
const RESULT: &str = "report.json";
const PENDING: &str = ".report.pending";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunnerError {
    Custody,
    Authorization,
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

fn read_custody_file(path: &Path, limit: u64) -> Result<Vec<u8>, RunnerError> {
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
    bounded_read(file, limit).map_err(|_| RunnerError::Custody)
}

fn custody_manifest(path: &Path) -> Result<Manifest, RunnerError> {
    Manifest::parse(&read_custody_file(path, MANIFEST_BYTES)?)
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
    let directory = File::open(path).map_err(|_| RunnerError::Destination)?;
    if identity(&metadata) != identity(&directory.metadata().map_err(|_| RunnerError::Destination)?)
    {
        return Err(RunnerError::Destination);
    }
    Ok(directory)
}

fn identity(meta: &fs::Metadata) -> (u64, u64) {
    (meta.dev(), meta.ino())
}

fn snapshot_separation(
    snapshot: &Path,
    destination: &Path,
    handle: &File,
) -> Result<(u64, u64), RunnerError> {
    let canonical = snapshot.canonicalize().map_err(|_| RunnerError::Snapshot)?;
    let source = identity(&fs::metadata(snapshot).map_err(|_| RunnerError::Snapshot)?);
    for name in [PENDING, RESULT] {
        if canonical == destination.join(name) {
            return Err(RunnerError::Destination);
        }
        match statat(handle, name, AtFlags::empty()) {
            Ok(meta) if (meta.st_dev, meta.st_ino) == source => {
                return Err(RunnerError::Destination);
            }
            Ok(_) | Err(Errno::NOENT) => (),
            Err(_) => return Err(RunnerError::Destination),
        }
    }
    Ok(source)
}

fn destination_matches(path: &Path, handle: &File) -> bool {
    match (fs::symlink_metadata(path), handle.metadata()) {
        (Ok(at_path), Ok(open)) => {
            at_path.is_dir() && at_path.mode() & 0o077 == 0 && identity(&at_path) == identity(&open)
        }
        _ => false,
    }
}

fn existing_report(handle: &File) -> Result<Option<File>, RunnerError> {
    let meta = match statat(handle, RESULT, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(meta) => meta,
        Err(Errno::NOENT) => return Ok(None),
        Err(_) => return Err(RunnerError::Destination),
    };
    if FileType::from_raw_mode(meta.st_mode) != FileType::RegularFile
        || meta.st_nlink != 1
        || meta.st_mode & 0o077 != 0
    {
        return Err(RunnerError::Destination);
    }
    let file = File::from(
        openat(
            handle,
            RESULT,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| RunnerError::Destination)?,
    );
    let opened = file.metadata().map_err(|_| RunnerError::Destination)?;
    if identity(&opened) != (meta.st_dev, meta.st_ino)
        || !opened.is_file()
        || opened.nlink() != 1
        || opened.mode() & 0o077 != 0
    {
        return Err(RunnerError::Destination);
    }
    Ok(Some(file))
}

fn publish(
    dir: &Path,
    handle: &File,
    bytes: &[u8],
    approve: impl Fn() -> Result<(), RunnerError>,
) -> Result<(), RunnerError> {
    if bytes.len() as u64 > REPORT_BYTES {
        return Err(RunnerError::Audit);
    }
    if !destination_matches(dir, handle) {
        return Err(RunnerError::Destination);
    }
    if let Some(file) = existing_report(handle)? {
        let prior = bounded_read(file, REPORT_BYTES).map_err(|_| RunnerError::Destination)?;
        if prior != bytes {
            return Err(RunnerError::Conflict);
        }
        approve()?;
    } else {
        // A stale name does not establish ownership of its contents. Leave
        // it in place and fail closed if staging cannot be created afresh.
        let mut staged = File::from(
            openat(
                handle,
                PENDING,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(|_| RunnerError::Destination)?,
        );
        staged
            .write_all(bytes)
            .and_then(|()| staged.sync_all())
            .map_err(|_| RunnerError::Destination)?;
        let stage = statat(handle, PENDING, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|_| RunnerError::Destination)?;
        let opened = staged.metadata().map_err(|_| RunnerError::Destination)?;
        if identity(&opened) != (stage.st_dev, stage.st_ino)
            || stage.st_nlink != 1
            || !destination_matches(dir, handle)
        {
            return Err(RunnerError::Destination);
        }
        approve()?;
        renameat_with(handle, PENDING, handle, RESULT, RenameFlags::NOREPLACE).map_err(|err| {
            if err == Errno::EXIST {
                RunnerError::Conflict
            } else {
                RunnerError::PublicationUncertain
            }
        })?;
    }
    // Also sync on a byte-identical retry of an uncertain commit.
    handle
        .sync_all()
        .map_err(|_| RunnerError::PublicationUncertain)?;
    if !destination_matches(dir, handle) {
        return Err(RunnerError::PublicationUncertain);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ApprovalPhase {
    Intake,
    ScanPage,
    Publish,
}

fn execute(
    manifest: &Manifest,
    snapshot: &Path,
    destination: &Path,
    start: Date,
    end: Date,
) -> Result<(), RunnerError> {
    execute_with_approval(
        manifest,
        snapshot,
        destination,
        start,
        end,
        None,
        |_| Ok(()),
    )
}

fn execute_with_approval(
    manifest: &Manifest,
    snapshot: &Path,
    destination: &Path,
    start: Date,
    end: Date,
    provenance: Option<&approval::JobProvenance>,
    check_approval: impl Fn(ApprovalPhase) -> Result<(), RunnerError>,
) -> Result<(), RunnerError> {
    check_approval(ApprovalPhase::Intake)?;
    if !(1..=62).contains(&(end - start).whole_days())
        || end.midnight().assume_utc() > manifest.cutoff
    {
        return Err(RunnerError::Window);
    }
    let folder = private_dir(destination)?;
    // Linux flock on the existing directory inode also serializes retries
    // and avoids a replaceable lock-file name.
    FileExt::try_lock_exclusive(&folder).map_err(|_| RunnerError::Busy)?;
    let source = snapshot_separation(snapshot, destination, &folder)?;
    validate_snapshot(snapshot, manifest)?;
    let aggregate = legacy_snapshot_report_scoped(snapshot, start, end, &|| {
        check_approval(ApprovalPhase::ScanPage).map_err(|_| LedgerError::BindingMismatch)
    })
    .map_err(|failure| match failure {
        LedgerError::BindingMismatch => RunnerError::Authorization,
        LedgerError::Capacity => RunnerError::Audit,
        _ => RunnerError::Snapshot,
    })?;
    validate_snapshot(snapshot, manifest)?;
    if snapshot_separation(snapshot, destination, &folder)? != source {
        return Err(RunnerError::Snapshot);
    }
    let cutoff = manifest
        .cutoff
        .format(&Rfc3339)
        .map_err(|_| RunnerError::Manifest)?;
    let mut report = json!({
        "schema": 1,
        "source_schema": SCHEMA,
        "backup_ref": manifest.backup_ref,
        "verified_cutoff_utc": cutoff,
        "audit": aggregate,
    });
    if let Some(provenance) = provenance {
        report["approved_job"] = provenance.report_fields();
    }
    let mut bytes = serde_json::to_vec(&report).map_err(|_| RunnerError::Audit)?;
    bytes.push(b'\n');
    publish(destination, &folder, &bytes, || {
        check_approval(ApprovalPhase::Publish)
    })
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
