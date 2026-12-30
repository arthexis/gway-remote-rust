use super::*;
use std::{
    fs::OpenOptions,
    os::unix::fs::OpenOptionsExt,
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    sync::atomic::{AtomicU32, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

struct Temp(std::path::PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "gway-runner-{}-{stamp}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn snapshot(dir: &Path) -> (std::path::PathBuf, Manifest) {
    let source = dir.join("legacy.sqlite");
    let db = rusqlite::Connection::open(&source).unwrap();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).unwrap();
    db.execute_batch(
        "CREATE TABLE requests (created_at TEXT, state TEXT, command TEXT);
        INSERT INTO requests VALUES ('2026-12-28T20:00:00Z', 'succeeded',
                                     'git private-argument && gh status');",
    )
    .unwrap();
    drop(db);
    let bytes = fs::read(&source).unwrap();
    let digest = Sha256Digest::from_bytes(Sha256::digest(&bytes).into());
    let metadata = json!({
        "version": 1,
        "source_schema": SCHEMA,
        "backup_ref": "1234567890abcdef1234567890abcdef",
        "cutoff_utc": "2026-12-29T00:00:00Z",
        "snapshot_bytes": bytes.len(),
        "snapshot_sha256": digest
    });
    let manifest = Manifest::parse(&serde_json::to_vec(&metadata).unwrap()).unwrap();
    (source, manifest)
}

fn interval() -> (Date, Date) {
    let to = Date::from_ordinal_date(2026, 363).unwrap();
    (to.previous_day().unwrap(), to)
}

#[test]
fn demand_audit_runner_commits_only_closed_output_and_reconciles_retry() {
    let input = Temp::new();
    let output = Temp::new();
    let (source, manifest) = snapshot(&input.0);
    let bytes = fs::read(&source).unwrap();
    let (start, end) = interval();
    execute(&manifest, &source, &output.0, start, end).unwrap();
    let result = output.0.join(RESULT);
    let value = fs::read_to_string(&result).unwrap();
    let json: Value = serde_json::from_str(&value).unwrap();
    assert_eq!(json["audit"]["reducibility"]["stop_candidate"], 1);
    assert!(!value.contains("private-argument"));
    assert!(!value.contains(&manifest.digest.to_string()));
    assert_eq!(fs::metadata(&result).unwrap().mode() & 0o077, 0);
    assert_eq!(fs::read(&source).unwrap(), bytes);
    let mut pending = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(output.0.join(PENDING))
        .unwrap();
    pending.write_all(b"incomplete").unwrap();
    drop(pending);
    execute(&manifest, &source, &output.0, start, end).unwrap();
    assert_eq!(fs::read(output.0.join(PENDING)).unwrap(), b"incomplete");
    assert_eq!(fs::read_to_string(&result).unwrap(), value);
    assert_eq!(
        execute(
            &manifest,
            &source,
            &output.0,
            start.previous_day().unwrap(),
            end
        ),
        Err(RunnerError::Conflict)
    );
    assert_eq!(fs::read_to_string(&result).unwrap(), value);
}

#[test]
fn demand_audit_runner_rejects_untrusted_manifest_and_duplicate_keys() {
    let location = Temp::new();
    let path = location.0.join("untrusted.json");
    fs::write(&path, b"{}").unwrap();
    // The parent has a world-writable ancestor even if CI runs as root.
    assert!(custody_manifest(&path).is_err());
    assert_eq!(
        Manifest::parse(br#"{"version":1,"version":1}"#).err(),
        Some(RunnerError::Manifest)
    );
}

#[test]
fn demand_audit_runner_bad_window_hash_or_busy_never_publishes() {
    let input = Temp::new();
    let output = Temp::new();
    let (source, mut manifest) = snapshot(&input.0);
    let (start, end) = interval();
    assert_eq!(
        execute(
            &manifest,
            &source,
            &output.0,
            start,
            end.next_day().unwrap()
        ),
        Err(RunnerError::Window)
    );
    let directory = File::open(&output.0).unwrap();
    FileExt::try_lock_exclusive(&directory).unwrap();
    assert_eq!(
        execute(&manifest, &source, &output.0, start, end),
        Err(RunnerError::Busy)
    );
    drop(directory);
    manifest.digest = Sha256Digest::from_bytes([0; 32]);
    assert_eq!(
        execute(&manifest, &source, &output.0, start, end),
        Err(RunnerError::Snapshot)
    );
    assert!(!output.0.join(RESULT).exists());
    assert!(!output.0.join(PENDING).exists());
}

#[test]
fn demand_audit_runner_rejects_aliased_output_and_preserves_existing_file() {
    let input = Temp::new();
    let output = Temp::new();
    let (source, manifest) = snapshot(&input.0);
    let (start, end) = interval();
    symlink(&source, output.0.join(RESULT)).unwrap();
    let bytes = fs::read(&source).unwrap();
    assert_eq!(
        execute(&manifest, &source, &output.0, start, end),
        Err(RunnerError::Destination)
    );
    assert_eq!(fs::read(&source).unwrap(), bytes);
}

#[test]
fn demand_audit_runner_rejects_reserved_snapshot_names_before_reading() {
    for name in [PENDING, RESULT] {
        let fixture = Temp::new();
        let (original, mut manifest) = snapshot(&fixture.0);
        let colliding = fixture.0.join(name);
        fs::rename(original, &colliding).unwrap();
        let before = fs::read(&colliding).unwrap();
        manifest.digest = Sha256Digest::from_bytes([0; 32]);
        let (start, end) = interval();
        assert_eq!(
            execute(&manifest, &colliding, &fixture.0, start, end),
            Err(RunnerError::Destination),
            "{name}"
        );
        assert_eq!(fs::read(&colliding).unwrap(), before);
        let other = if name == PENDING { RESULT } else { PENDING };
        assert!(!fixture.0.join(other).exists());
    }
}

#[test]
fn demand_audit_runner_rejects_both_reserved_symlink_and_hardlink_aliases() {
    for name in [PENDING, RESULT] {
        for hard in [false, true] {
            let input = Temp::new();
            let output = Temp::new();
            let (source, mut manifest) = snapshot(&input.0);
            let entry = output.0.join(name);
            if hard {
                fs::hard_link(&source, &entry).unwrap();
            } else {
                symlink(&source, &entry).unwrap();
            }
            let before = fs::read(&source).unwrap();
            let inode = identity(&fs::symlink_metadata(&entry).unwrap());
            manifest.digest = Sha256Digest::from_bytes([0; 32]);
            let (start, end) = interval();
            assert_eq!(
                execute(&manifest, &source, &output.0, start, end),
                Err(RunnerError::Destination),
                "{name}, hardlink={hard}"
            );
            assert_eq!(fs::read(&source).unwrap(), before);
            assert_eq!(fs::read(&entry).unwrap(), before);
            assert_eq!(identity(&fs::symlink_metadata(&entry).unwrap()), inode);
        }
    }
}

#[test]
fn demand_audit_runner_leaves_foreign_pending_in_place() {
    let input = Temp::new();
    let output = Temp::new();
    let (source, manifest) = snapshot(&input.0);
    let before = fs::read(&source).unwrap();
    let pending = output.0.join(PENDING);
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&pending)
        .unwrap();
    file.write_all(b"unrelated private file").unwrap();
    let inode = identity(&file.metadata().unwrap());
    let (start, end) = interval();
    assert_eq!(
        execute(&manifest, &source, &output.0, start, end),
        Err(RunnerError::Destination)
    );
    assert_eq!(fs::read(&pending).unwrap(), b"unrelated private file");
    assert_eq!(identity(&fs::metadata(&pending).unwrap()), inode);
    assert_eq!(fs::read(&source).unwrap(), before);
    assert!(!output.0.join(RESULT).exists());
}

#[test]
fn demand_audit_runner_rejects_renamed_destination_before_publish() {
    let output = Temp::new();
    let destination = output.0.join("destination");
    let relocated = output.0.join("relocated");
    let private = || {
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700).create(&destination).unwrap();
    };
    private();
    let opened = private_dir(&destination).unwrap();
    FileExt::try_lock_exclusive(&opened).unwrap();
    fs::rename(&destination, &relocated).unwrap();
    private();
    assert_eq!(
        publish(&destination, &opened, b"{}"),
        Err(RunnerError::Destination)
    );
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&relocated).unwrap().count(), 0);
}

#[test]
fn demand_audit_runner_blocks_publication_after_approval_expires() {
    let input = Temp::new();
    let output = Temp::new();
    let (source, manifest) = snapshot(&input.0);
    let before = fs::read(&source).unwrap();
    let (start, end) = interval();
    let checks = std::cell::Cell::new(0);
    let result = execute_with_approval(&manifest, &source, &output.0, start, end, None, || {
        checks.set(checks.get() + 1);
        if checks.get() == 1 {
            Ok(())
        } else {
            Err(RunnerError::Authorization)
        }
    });
    assert_eq!(result, Err(RunnerError::Authorization));
    assert_eq!(checks.get(), 2);
    assert_eq!(fs::read(&source).unwrap(), before);
    assert_eq!(fs::read_dir(&output.0).unwrap().count(), 0);
}
