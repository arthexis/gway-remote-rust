use super::super::{corrupt_fixture, worker_reconciliation::active};
use super::{Scratch, backup, limits, ordinary_peer, rid, trusted};
use remote_ledger::{
    LedgerError, LegacyMaintenance, WriterSession, export_legacy_requests, stage_legacy_requests,
};
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::fs;

const MARKER: &str = ".remote-ledger-legacy-v1";

fn hash(data: &[u8]) -> remote_protocol::Sha256Digest {
    remote_protocol::Sha256Digest::from_bytes(Sha256::digest(data).into())
}

fn images() -> (Scratch, Scratch) {
    let backup = backup();
    let dest = Scratch::new();
    stage_legacy_requests(
        &backup.ledger(),
        &dest.ledger(),
        trusted(),
        limits(&backup.ledger()),
    )
    .unwrap();
    (backup, dest)
}

#[test]
fn marker_binds_both_images_and_the_prior_projection_without_replacing_evidence() {
    let (backup, dest) = images();
    let source = backup.ledger();
    let stage = dest.ledger();
    let marker = dest.0.join(MARKER);
    let mut budget = limits(&source);
    let original = fs::read(&source).unwrap();
    let staged = fs::read(&stage).unwrap();
    budget.staging_bytes = staged.len() as u64;
    let id: String = Connection::open(&stage)
        .unwrap()
        .query_row("SELECT id FROM ledger_identity", [], |r| r.get(0))
        .unwrap();
    let manifest = trusted();
    let expected = format!(
        "[\"gway-legacy-stage-v1\",10,\"{}\",{},{},\"{}\",{},\"{}\",{},\"{}\"]\n",
        id,
        manifest.records,
        manifest.bytes,
        manifest.sha256,
        original.len(),
        hash(&original),
        staged.len(),
        hash(&staged)
    );
    let total = (original.len() + staged.len() + expected.len()) as u64;
    let session = LegacyMaintenance::open(&source, &stage).unwrap();
    for ceiling in [0, original.len() as u64, total - 1] {
        assert_eq!(
            session.publish(manifest, budget, ceiling),
            Err(LedgerError::Capacity)
        );
        assert!(!marker.exists());
    }
    let mut tight = budget;
    tight.staging_bytes -= 1;
    assert_eq!(
        session.publish(manifest, tight, u64::MAX),
        Err(LedgerError::Capacity)
    );
    let mut wrong = manifest;
    wrong.sha256 = remote_protocol::Sha256Digest::from_bytes([0; 32]);
    assert_eq!(
        session.publish(wrong, budget, total),
        Err(LedgerError::BindingMismatch)
    );
    assert!(!marker.exists());
    let digest = session.publish(manifest, budget, total).unwrap();
    assert_eq!(digest.to_string(), hash(expected.as_bytes()).to_string());
    assert_eq!(
        session.publish(manifest, budget, total),
        Err(LedgerError::AlreadyExists)
    );
    drop(session);
    let reopened = LegacyMaintenance::open(&source, &stage).unwrap();
    reopened.verify(manifest, budget, total, digest).unwrap();
    assert!(
        reopened
            .verify(manifest, budget, total - 1, digest)
            .is_err()
    );
    assert!(
        reopened
            .verify(manifest, budget, total, wrong.sha256)
            .is_err()
    );
    assert_eq!(fs::read_to_string(&marker).unwrap(), expected);
    assert_eq!(fs::read(source.as_path()).unwrap(), original);
    assert_eq!(fs::read(stage.as_path()).unwrap(), staged);
    assert_eq!(fs::read_dir(&backup.0).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&dest.0).unwrap().count(), 3);
}

#[test]
fn maintenance_excludes_serving_and_later_worker_evidence_invalidates_a_stage() {
    let (backup, dest) = images();
    let source = backup.ledger();
    let stage = dest.ledger();
    let budget = limits(&source);
    let offline = LegacyMaintenance::open(&source, &stage).unwrap();
    assert!(matches!(
        WriterSession::open_existing(&stage, budget.records),
        Err(LedgerError::WriterBusy)
    ));
    drop(offline);
    let mut writer = WriterSession::open_existing(&stage, budget.records).unwrap();
    assert!(matches!(
        LegacyMaintenance::open(&source, &stage),
        Err(LedgerError::WriterBusy)
    ));
    writer
        .reconcile_worker(
            &ordinary_peer(),
            rid(1),
            &active(rid(1), "running", false),
            2,
        )
        .unwrap();
    drop(writer);
    let before = fs::read(&stage).unwrap();
    let offline = LegacyMaintenance::open(&source, &stage).unwrap();
    assert_eq!(
        offline.publish(trusted(), budget, u64::MAX),
        Err(LedgerError::BindingMismatch)
    );
    assert!(!dest.0.join(MARKER).exists());
    assert_eq!(fs::read(&stage).unwrap(), before);
}

#[test]
fn changing_only_backup_metadata_invalidates_the_full_image_digest() {
    let (backup, dest) = images();
    let source = backup.ledger();
    let stage = dest.ledger();
    let budget = limits(&source);
    let digest = LegacyMaintenance::open(&source, &stage)
        .unwrap()
        .publish(trusted(), budget, u64::MAX)
        .unwrap();
    Connection::open(&source)
        .unwrap()
        .pragma_update(None, "user_version", 123)
        .unwrap();
    assert_eq!(
        export_legacy_requests(&source, budget, std::io::sink()).unwrap(),
        trusted()
    );
    let verify = LegacyMaintenance::open(&source, &stage).unwrap();
    assert_eq!(
        verify.verify(trusted(), budget, u64::MAX, digest),
        Err(LedgerError::BindingMismatch)
    );
}

#[test]
fn changed_private_text_or_initial_evidence_blocks_publication() {
    for (trigger, change) in [
        (
            "request_payloads_no_update",
            "UPDATE request_payloads SET payload='different'",
        ),
        (
            "request_events_no_update",
            "UPDATE request_events SET state='dispatched' WHERE state='uncertain'",
        ),
        (
            "ledger_identity_no_update",
            "UPDATE ledger_identity SET writer_path='elsewhere'",
        ),
    ] {
        let (backup, dest) = images();
        let source = backup.ledger();
        let stage = dest.ledger();
        corrupt_fixture(&Connection::open(&stage).unwrap(), trigger, change);
        let session = LegacyMaintenance::open(&source, &stage).unwrap();
        assert!(
            session
                .publish(trusted(), limits(&source), u64::MAX)
                .is_err()
        );
        assert!(!dest.0.join(MARKER).exists());
    }
}

#[test]
fn sidecars_wal_and_trailing_bytes_prevent_cold_verification() {
    let (backup, dest) = images();
    let source = backup.ledger();
    let stage = dest.ledger();
    let budget = limits(&source);
    for dir in [&backup, &dest] {
        for suffix in ["-wal", "-shm", "-journal"] {
            let sidecar = dir.0.join(format!("ledger.sqlite{suffix}"));
            fs::write(&sidecar, b"residual").unwrap();
            assert!(
                LegacyMaintenance::open(&source, &stage)
                    .and_then(|session| session.publish(trusted(), budget, u64::MAX))
                    .is_err()
            );
            assert_eq!(fs::read(&sidecar).unwrap(), b"residual");
            fs::remove_file(sidecar).unwrap();
        }
    }
    let original = fs::read(&stage).unwrap();
    let mut padded = original.clone();
    padded.extend([0; 4096]);
    fs::write(&stage, padded).unwrap();
    assert!(
        LegacyMaintenance::open(&source, &stage)
            .unwrap()
            .publish(trusted(), budget, u64::MAX)
            .is_err()
    );
    fs::write(&stage, original).unwrap();
    Connection::open(&stage)
        .unwrap()
        .pragma_update(None, "journal_mode", "WAL")
        .unwrap();
    assert!(
        LegacyMaintenance::open(&source, &stage)
            .unwrap()
            .publish(trusted(), budget, u64::MAX)
            .is_err()
    );
    assert!(!dest.0.join(MARKER).exists());
}

#[test]
fn an_interrupted_or_modified_marker_is_neither_trusted_nor_overwritten() {
    let (backup, dest) = images();
    let source = backup.ledger();
    let stage = dest.ledger();
    let budget = limits(&source);
    let marker = dest.0.join(MARKER);
    let digest = LegacyMaintenance::open(&source, &stage)
        .unwrap()
        .publish(trusted(), budget, u64::MAX)
        .unwrap();
    let mut altered = fs::read(&marker).unwrap();
    altered[3] ^= 1;
    for bytes in [&altered[..], &altered[..8]] {
        fs::write(&marker, bytes).unwrap();
        let session = LegacyMaintenance::open(&source, &stage).unwrap();
        assert!(session.verify(trusted(), budget, u64::MAX, digest).is_err());
        assert_eq!(
            session.publish(trusted(), budget, u64::MAX),
            Err(LedgerError::AlreadyExists)
        );
        assert_eq!(fs::read(&marker).unwrap(), bytes);
    }
}

#[cfg(unix)]
#[test]
fn private_marker_rejects_aliases_and_broadened_permissions() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    let (backup, dest) = images();
    let source = backup.ledger();
    let stage = dest.ledger();
    let budget = limits(&source);
    let marker = dest.0.join(MARKER);
    let digest = LegacyMaintenance::open(&source, &stage)
        .unwrap()
        .publish(trusted(), budget, u64::MAX)
        .unwrap();
    assert_eq!(fs::metadata(&marker).unwrap().mode() & 0o777, 0o600);
    let other = dest.0.join("saved");
    fs::hard_link(&marker, &other).unwrap();
    let check = || {
        LegacyMaintenance::open(&source, &stage).unwrap().verify(
            trusted(),
            budget,
            u64::MAX,
            digest,
        )
    };
    assert!(check().is_err());
    fs::remove_file(&marker).unwrap();
    symlink(&other, &marker).unwrap();
    assert!(check().is_err());
    fs::remove_file(&marker).unwrap();
    fs::rename(&other, &marker).unwrap();
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(check().is_err());
}

#[test]
fn free_pages_in_the_retained_backup_count_towards_the_combined_ceiling() {
    let backup = backup();
    let dest = Scratch::new();
    let source = backup.ledger();
    let stage = dest.ledger();
    let db = Connection::open(&source).unwrap();
    db.execute_batch(
        "PRAGMA auto_vacuum=NONE; VACUUM; CREATE TABLE scratch(data BLOB);
        INSERT INTO scratch VALUES(zeroblob(65536)); DROP TABLE scratch;",
    )
    .unwrap();
    let free: u32 = db
        .query_row(
            "SELECT freelist_count*page_size FROM pragma_freelist_count,pragma_page_size",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(free > 4096);
    drop(db);
    let budget = limits(&source);
    stage_legacy_requests(&source, &stage, trusted(), budget).unwrap();
    let main_lengths = budget.source_bytes + fs::metadata(&stage).unwrap().len();
    let session = LegacyMaintenance::open(&source, &stage).unwrap();
    assert_eq!(
        session.publish(trusted(), budget, main_lengths - u64::from(free) + 4096),
        Err(LedgerError::Capacity)
    );
    assert!(!dest.0.join(MARKER).exists());
    session
        .publish(trusted(), budget, main_lengths + 4096)
        .unwrap();
}

#[test]
fn later_exit_evidence_blocks_publication_even_when_the_terminal_state_is_unchanged() {
    use super::super::{
        KEY,
        worker_reconciliation::{peer, reply, result},
    };
    use remote_auth::NodeIntent;

    let (backup, dest) = images();
    let source = backup.ledger();
    let stage = dest.ledger();
    let budget = limits(&source);
    let mut writer = WriterSession::open_existing(&stage, budget.records).unwrap();
    let before = writer.get(rid(3)).unwrap().unwrap();
    let mut fields = result("failed");
    fields["exit_code"] = 7.into();
    let observed = reply(
        "test-node-a",
        rid(3),
        "result",
        before.binding().profile(),
        fields,
    );
    let call = peer(1, "test-node-a", KEY, NodeIntent::ProfiledExecution);
    let after = writer
        .reconcile_worker(&call, rid(3), &observed, 2)
        .unwrap();
    assert_eq!(before.state(), after.state());
    assert_eq!(after.legacy_exit_code(), Some(7));
    drop(writer);
    let session = LegacyMaintenance::open(&source, &stage).unwrap();
    assert_eq!(
        session.publish(trusted(), budget, u64::MAX),
        Err(LedgerError::BindingMismatch)
    );
    assert!(!dest.0.join(MARKER).exists());
    drop(session);
    assert_eq!(
        WriterSession::open_existing(&stage, budget.records)
            .unwrap()
            .get(rid(3))
            .unwrap(),
        Some(after)
    );
}
