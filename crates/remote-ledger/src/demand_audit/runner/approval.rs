//! Local job grant consumed after the official custody service has authenticated
//! the owner approval and upstream backup. There is no remote fetch or dispatch.
use super::*;
use rustix::{
    fs::{StatVfsMountFlags, statvfs},
    process::geteuid,
};
use std::path::PathBuf;

const GRANT_BYTES: u64 = 8192;
const ARTIFACT_BYTES: u64 = 64 * 1024 * 1024;
const PURPOSE: &str = "node_exec_multiple_demand";

pub(super) struct JobProvenance {
    job_ref: String,
    artifact_commit: String,
    artifact_sha256: Sha256Digest,
}

impl JobProvenance {
    pub(super) fn report_fields(&self) -> Value {
        json!({
            "job_ref": self.job_ref,
            "artifact_commit": self.artifact_commit,
            "artifact_sha256": self.artifact_sha256,
        })
    }
}

struct Grant {
    provenance: JobProvenance,
    uid: u32,
    manifest: PathBuf,
    manifest_sha256: Sha256Digest,
    snapshot: PathBuf,
    destination: PathBuf,
    start: Date,
    end: Date,
    not_before: OffsetDateTime,
    expires: OffsetDateTime,
}

impl Grant {
    fn parse(raw: &[u8]) -> Result<Self, RunnerError> {
        let invalid = RunnerError::Authorization;
        let raw = raw.strip_suffix(b"\n").unwrap_or(raw);
        let value: Value = serde_json::from_slice(raw).map_err(|_| invalid)?;
        if value.as_object().map(serde_json::Map::len) != Some(14)
            || value["version"] != 1
            || value["purpose"] != PURPOSE
            || serde_json::to_vec(&value).map_err(|_| invalid)? != raw
        {
            return Err(invalid);
        }
        let text = |key: &str| value[key].as_str().ok_or(invalid);
        let sha = |key: &str| text(key)?.parse().map_err(|_| invalid);
        let path = |key: &str| {
            let path = PathBuf::from(text(key)?);
            if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
                return Err(invalid);
            }
            Ok(path)
        };
        let format = time::format_description::parse_borrowed::<2>("[year]-[month]-[day]")
            .map_err(|_| invalid)?;
        let date = |key: &str| Date::parse(text(key)?, &format).map_err(|_| invalid);
        let instant = |key: &str| {
            OffsetDateTime::parse(text(key)?, &Rfc3339)
                .ok()
                .filter(|time| time.offset() == UtcOffset::UTC)
                .ok_or(invalid)
        };
        let uid = value["runner_uid"]
            .as_u64()
            .and_then(|uid| u32::try_from(uid).ok())
            .filter(|uid| *uid != 0)
            .ok_or(invalid)?;
        let (start, end) = (date("start_utc")?, date("end_utc_exclusive")?);
        let (not_before, expires) = (instant("not_before_utc")?, instant("expires_utc")?);
        if !(1..=62).contains(&(end - start).whole_days()) || not_before >= expires {
            return Err(invalid);
        }
        Ok(Self {
            provenance: JobProvenance {
                job_ref: lower_hex(&value["job_ref"], 32).map_err(|_| invalid)?,
                artifact_commit: lower_hex(&value["artifact_commit"], 40).map_err(|_| invalid)?,
                artifact_sha256: sha("artifact_sha256")?,
            },
            uid,
            manifest: path("manifest")?,
            manifest_sha256: sha("manifest_sha256")?,
            snapshot: path("snapshot")?,
            destination: path("destination")?,
            start,
            end,
            not_before,
            expires,
        })
    }

    fn authorize(&self, uid: u32, now: OffsetDateTime) -> Result<(), RunnerError> {
        if uid != self.uid || !(self.not_before..self.expires).contains(&now) {
            return Err(RunnerError::Authorization);
        }
        Ok(())
    }

    fn authorize_current(
        &self,
        uid: u32,
        now: OffsetDateTime,
        original: &[u8],
        current: &[u8],
    ) -> Result<(), RunnerError> {
        self.authorize(uid, now)?;
        if current != original {
            return Err(RunnerError::Authorization);
        }
        Ok(())
    }

    fn verify_artifact(&self, actual: Sha256Digest) -> Result<(), RunnerError> {
        if self.provenance.artifact_sha256 != actual {
            return Err(RunnerError::Authorization);
        }
        Ok(())
    }

    fn bound_manifest(&self, bytes: &[u8]) -> Result<Manifest, RunnerError> {
        if Sha256Digest::from_bytes(Sha256::digest(bytes).into()) != self.manifest_sha256 {
            return Err(RunnerError::Authorization);
        }
        Manifest::parse(bytes)
    }
}

fn executable_sha256() -> Result<Sha256Digest, RunnerError> {
    // Linux exposes the inode of the running executable, even after rename.
    let file = File::open("/proc/self/exe").map_err(|_| RunnerError::Authorization)?;
    let length = file
        .metadata()
        .map_err(|_| RunnerError::Authorization)?
        .len();
    if !(1..=ARTIFACT_BYTES).contains(&length) {
        return Err(RunnerError::Authorization);
    }
    let mut source = file.take(length + 1);
    let mut hash = Sha256::new();
    let mut buf = [0; 16 * 1024];
    let mut seen = 0;
    loop {
        let count = source
            .read(&mut buf)
            .map_err(|_| RunnerError::Authorization)?;
        if count == 0 {
            break;
        }
        seen += count as u64;
        hash.update(&buf[..count]);
    }
    if seen != length {
        return Err(RunnerError::Authorization);
    }
    Ok(Sha256Digest::from_bytes(hash.finalize().into()))
}

fn require_read_only_mount(snapshot: &Path) -> Result<(), RunnerError> {
    let flags = statvfs(snapshot).map_err(|_| RunnerError::Custody)?.f_flag;
    if !flags.contains(StatVfsMountFlags::RDONLY) {
        return Err(RunnerError::Custody);
    }
    Ok(())
}

/// Execute only the scope in the stable, root-custodied owner grant. The
/// official launcher must verify its artifact before execution and enforce
/// the immutable input mount, bounded resources and private output policy.
pub fn run_approved_offline_job(grant_path: &Path) -> Result<(), RunnerError> {
    let raw = read_custody_file(grant_path, GRANT_BYTES)?;
    let grant = Grant::parse(&raw)?;
    let uid = geteuid().as_raw();
    let check_approval = || {
        let current = read_custody_file(grant_path, GRANT_BYTES)?;
        grant.authorize_current(uid, OffsetDateTime::now_utc(), &raw, &current)
    };
    check_approval()?;
    grant.verify_artifact(executable_sha256()?)?;
    let manifest = grant.bound_manifest(&read_custody_file(&grant.manifest, MANIFEST_BYTES)?)?;
    execute_with_approval(
        &manifest,
        &grant.snapshot,
        &grant.destination,
        grant.start,
        grant.end,
        Some(&grant.provenance),
        |_| {
            check_approval()?;
            require_read_only_mount(&grant.snapshot)
        },
    )
}

#[cfg(test)]
mod tests;
