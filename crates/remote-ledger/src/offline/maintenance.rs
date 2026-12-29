//! Cold verification of the preserved backup and a committed, unused stage.
//! The marker is evidence only. It never selects a writer or restores a DB.
use super::*;
use std::io::{Read, Write};

const MARKER: &str = ".remote-ledger-legacy-v1";

/// Hold the existing installation lease throughout verification and publication.
/// The caller must keep both absolute directory trees private, stationary and
/// exclusively controlled, with no live SQLite users. Validate Windows ACLs
/// externally. Preserve the original, independently synced backup in place.
/// The lease covers cooperating stage writers only.
pub struct LegacyMaintenance<'a> {
    source: &'a Path,
    stage: &'a Path,
    canonical: String,
    _lease: fs::File,
}

impl<'a> LegacyMaintenance<'a> {
    pub fn open(source: &'a Path, stage: &'a Path) -> Result<Self, LedgerError> {
        let canonical = separate_paths(source, stage)?;
        validate_file(stage)?;
        let lease = writer::acquire(stage, false)?;
        Ok(Self {
            source,
            stage,
            canonical,
            _lease: lease,
        })
    }

    // Compare every request with the retained source, independently of the
    // pre-commit readback. No later events, even for apparently identical
    // outcomes, may be erased by treating this store as an unused stage.
    fn evidence(
        &self,
        expected: LegacyManifest,
        limits: LegacyLimits,
        retained_bytes: u64,
    ) -> Result<Vec<u8>, LedgerError> {
        let source_len = validate_file(self.source)?.len();
        let (mut db, stage_len) = open_image(self.stage, limits.staging_bytes)?;
        let remaining = retained_bytes
            .checked_sub(source_len)
            .and_then(|n| n.checked_sub(stage_len))
            .ok_or(LedgerError::Capacity)?;
        let tx = db.transaction().map_err(storage)?;
        check_size(&tx, stage_len)?;
        let (id, path, native_output, _) = validate_schema(&tx)?;
        if path.as_deref() != Some(self.canonical.as_str()) {
            return Err(LedgerError::WrongLedger);
        }
        check_integrity(&tx)?;
        let pristine: bool = tx
            .query_row(
                "SELECT (SELECT count(*) FROM requests)=?1 AND NOT EXISTS(
              SELECT 1 FROM request_events WHERE event_no<>1 OR origin<>'legacy_import')",
                [expected.records],
                |r| r.get(0),
            )
            .map_err(invalid)?;
        if !pristine {
            return Err(LedgerError::BindingMismatch);
        }
        let observed = scan(self.source, limits, true, |s, _| {
            let stored =
                lookup(&tx, s.binding.owner.request_id())?.ok_or(LedgerError::BindingMismatch)?;
            if stored != *s {
                return Err(LedgerError::BindingMismatch);
            }
            load_private_payload(&tx, &stored)?;
            Ok(())
        })?;
        if observed != expected {
            return Err(LedgerError::BindingMismatch);
        }
        // Finish SQLite access before opening raw descriptors on these files.
        tx.commit().map_err(storage)?;
        db.close().map_err(storage)?;
        let mut data = serde_json::to_vec(&(
            "gway-legacy-stage-v1",
            if native_output {
                SCHEMA_VERSION
            } else {
                PREVIOUS_SCHEMA_VERSION
            },
            id,
            expected.records,
            expected.bytes,
            expected.sha256,
            source_len,
            fingerprint(self.source, source_len)?,
            stage_len,
            fingerprint(self.stage, stage_len)?,
        ))
        .map_err(storage)?;
        data.push(b'\n');
        if data.len() as u64 > remaining {
            return Err(LedgerError::Capacity);
        }
        Ok(data)
    }

    /// Publish once in the stage directory. Retain the returned digest
    /// independently. The byte ceiling covers the two main file lengths and
    /// marker, including unused pages. WAL and sidecars are refused. Filesystem
    /// allocation, metadata and future journal space require separate headroom.
    ///
    /// Requires local atomic no-replace hard links and synced, stable inputs.
    /// On Unix sync the containing directory after publication. Elsewhere the
    /// installer must provide the directory durability barrier. After an error
    /// or crash check the marker and quarantine incomplete attempts. Never
    /// replace an existing marker or infer activation from its presence.
    pub fn publish(
        &self,
        expected: LegacyManifest,
        limits: LegacyLimits,
        retained_bytes: u64,
    ) -> Result<Sha256Digest, LedgerError> {
        let marker = self.stage.with_file_name(MARKER);
        match fs::symlink_metadata(&marker) {
            Ok(_) => return Err(LedgerError::AlreadyExists),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return Err(LedgerError::Storage),
        }
        let data = self.evidence(expected, limits, retained_bytes)?;
        let temp = self.stage.with_file_name(format!(
            "{MARKER}.{}.tmp",
            RequestId::generate().map_err(storage)?
        ));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp).map_err(storage)?;
        let result = file
            .write_all(&data)
            .and_then(|_| file.sync_all())
            .and_then(|_| fs::hard_link(&temp, &marker));
        drop(file);
        fs::remove_file(&temp).map_err(storage)?;
        result.map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => LedgerError::AlreadyExists,
            _ => LedgerError::Storage,
        })?;
        #[cfg(unix)]
        fs::File::open(marker.parent().ok_or(LedgerError::Storage)?)
            .and_then(|dir| dir.sync_all())
            .map_err(storage)?;
        Ok(Sha256Digest::from_bytes(Sha256::digest(data).into()))
    }

    /// Recheck both complete images against the prior manifest and the
    /// independently retained digest. This check expires with offline control.
    pub fn verify(
        &self,
        expected: LegacyManifest,
        limits: LegacyLimits,
        retained_bytes: u64,
        trusted: Sha256Digest,
    ) -> Result<(), LedgerError> {
        let data = self.evidence(expected, limits, retained_bytes)?;
        let marker = self.stage.with_file_name(MARKER);
        if validate_file(&marker)?.len() != data.len() as u64
            || Sha256Digest::from_bytes(Sha256::digest(&data).into()) != trusted
            || fs::read(marker).map_err(storage)? != data
        {
            return Err(LedgerError::BindingMismatch);
        }
        Ok(())
    }
}

fn fingerprint(path: &Path, len: u64) -> Result<Sha256Digest, LedgerError> {
    standalone(path)?;
    let mut file = fs::File::open(path).map_err(storage)?.take(len);
    let mut hash = Sha256::new();
    let mut block = [0; 16384];
    loop {
        let n = file.read(&mut block).map_err(storage)?;
        if n == 0 {
            break;
        }
        hash.update(&block[..n]);
    }
    if file.limit() != 0 || validate_file(path)?.len() != len {
        return Err(LedgerError::BindingMismatch);
    }
    Ok(Sha256Digest::from_bytes(hash.finalize().into()))
}
