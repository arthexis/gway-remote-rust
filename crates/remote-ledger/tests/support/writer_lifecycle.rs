use super::{
    ORDINARY, Scratch, binding, fixture_binding, id, probe,
    worker_reconciliation::{active, cancel, ordinary_peer},
};
use remote_ledger::{
    ClaimOutcome, DispatchClaim, DispatchEvidence, LedgerError, LedgerState, RecoveryDisposition,
    ReserveOutcome, WriterSession,
};
use remote_protocol::{RequestId, StartRejection};
use std::{
    env, fs,
    io::{self, Read},
    num::NonZeroU32,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const LOCK: &str = ".remote-ledger-writer.lock";
const CHILD_PATH: &str = "REMOTE_LEDGER_TEST_ABANDONED_WRITER_PATH";

fn limit(entries: u32) -> NonZeroU32 {
    NonZeroU32::new(entries).unwrap()
}

fn claim(writer: &mut WriterSession, request: &remote_ledger::RequestBinding) -> DispatchClaim {
    match writer.claim(request, 110).unwrap() {
        ClaimOutcome::Claimed(proof) => proof,
        ClaimOutcome::Prior(_) => panic!("fixture request was already claimed"),
    }
}

struct ChildWriter(Child);

impl Drop for ChildWriter {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn process_writer_helper() {
    let Some(path) = env::var_os(CHILD_PATH) else {
        return;
    };
    let path = Path::new(&path);
    let mut writer = WriterSession::create_new(path, limit(3)).unwrap();
    let request = fixture_binding(1, ORDINARY);
    writer.reserve(&request, 100, 200).unwrap();
    let _claim = claim(&mut writer, &request);
    fs::write(path.with_extension("ready"), []).unwrap();
    let _ = io::stdin().read(&mut [0_u8; 1]).unwrap();
    assert!(matches!(
        writer.claim(&request, 150).unwrap(),
        ClaimOutcome::Prior(_)
    ));
}

#[test]
fn exclusive_writer_reopens_after_os_terminates_holder_and_keeps_persistent_claim() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let ready = path.with_extension("ready");
    let lock = scratch.0.join(LOCK);
    let mut child = ChildWriter(
        Command::new(env::current_exe().unwrap())
            .args(["--exact", "writer_lifecycle::process_writer_helper"])
            .env(CHILD_PATH, &path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready.exists() {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "writer helper exited before claiming"
        );
        assert!(
            Instant::now() < deadline,
            "writer helper did not become ready"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(lock.is_file());
    assert_eq!(
        WriterSession::open_existing(&path, limit(3)).err(),
        Some(LedgerError::WriterBusy)
    );
    let another = scratch.0.join("another.sqlite");
    assert_eq!(
        WriterSession::create_new(&another, limit(3)).err(),
        Some(LedgerError::WriterBusy)
    );
    assert!(!another.exists());

    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());
    assert_eq!(fs::read(&lock).unwrap(), b"");
    let mut reopened = WriterSession::open_existing(&path, limit(3)).unwrap();
    let request = fixture_binding(1, ORDINARY);
    let snapshot = reopened.get(id(&request)).unwrap().unwrap();
    assert_eq!(snapshot.state(), LedgerState::Dispatching);
    assert_eq!(snapshot.updated_at(), 110);
    assert!(matches!(
        reopened.claim(&request, 150).unwrap(),
        ClaimOutcome::Prior(prior) if prior == snapshot
    ));
    drop(reopened);
    assert_eq!(fs::read(&lock).unwrap(), b"");
}

#[test]
fn wrong_database_or_lock_object_cannot_become_a_writer() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let lock = scratch.0.join(LOCK);
    assert!(WriterSession::open_existing(&path, limit(2)).is_err());
    assert!(!path.exists());
    assert!(!lock.exists());
    assert!(WriterSession::create_new(&lock, limit(2)).is_err());
    fs::create_dir(&lock).unwrap();
    assert!(WriterSession::create_new(&path, limit(2)).is_err());
    assert!(!path.exists());
    fs::remove_dir(&lock).unwrap();

    drop(WriterSession::create_new(&path, limit(2)).unwrap());
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(WriterSession::open_existing(&path, limit(2)).is_err());
    assert!(path.is_dir());
    fs::remove_dir(&path).unwrap();
    fs::write(&path, b"foreign fixture").unwrap();
    assert!(WriterSession::open_existing(&path, limit(2)).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"foreign fixture");
}

#[cfg(unix)]
#[test]
fn unix_writer_rejects_sidecar_links_and_nonprivate_permissions() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    let scratch = Scratch::new();
    let lock = scratch.0.join(LOCK);
    let path = scratch.ledger();
    drop(WriterSession::create_new(&path, limit(2)).unwrap());
    let initial = fs::metadata(&lock).unwrap();
    assert_eq!(initial.mode() & 0o777, 0o600);
    assert_eq!(initial.nlink(), 1);
    drop(WriterSession::open_existing(&path, limit(2)).unwrap());
    assert_eq!(fs::metadata(&lock).unwrap().ino(), initial.ino());

    fs::set_permissions(&lock, fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(
        WriterSession::open_existing(&path, limit(2)).err(),
        Some(LedgerError::Storage)
    );
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();
    let alias = scratch.0.join("lock-alias");
    fs::hard_link(&lock, &alias).unwrap();
    assert_eq!(
        WriterSession::open_existing(&path, limit(2)).err(),
        Some(LedgerError::Storage)
    );
    fs::remove_file(&alias).unwrap();
    fs::rename(&lock, &alias).unwrap();
    symlink(&alias, &lock).unwrap();
    assert_eq!(
        WriterSession::open_existing(&path, limit(2)).err(),
        Some(LedgerError::Storage)
    );
    assert!(fs::symlink_metadata(&lock).unwrap().is_symlink());
    fs::remove_file(&lock).unwrap();
    fs::rename(&alias, &lock).unwrap();

    symlink(&path, &alias).unwrap();
    assert_eq!(
        WriterSession::open_existing(&alias, limit(2)).err(),
        Some(LedgerError::Storage)
    );
    fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o720)).unwrap();
    let result = WriterSession::open_existing(&path, limit(2)).err();
    fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(result, Some(LedgerError::Storage));
}

#[test]
fn capacity_blocks_only_new_identities_even_after_terminal_and_reopening() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut writer = WriterSession::create_new(&path, limit(2)).unwrap();
    let first = fixture_binding(1, ORDINARY);
    let second = fixture_binding(2, ORDINARY);
    let denied = fixture_binding(3, ORDINARY);
    for request in [&first, &second] {
        assert!(matches!(
            writer.reserve(request, 100, 200).unwrap(),
            ReserveOutcome::Inserted(_)
        ));
    }
    assert_eq!(
        writer.reserve(&denied, 105, 250),
        Err(LedgerError::Capacity)
    );
    let prior = writer.get(id(&first)).unwrap().unwrap();
    assert_eq!(
        writer.reserve(&first, 105, 250).unwrap(),
        ReserveOutcome::Prior(prior)
    );
    let mismatched = binding(1, 2, "test-node-a", super::KEY, ORDINARY, super::DIGEST);
    assert_eq!(
        writer.reserve(&mismatched, 105, 250),
        Err(LedgerError::BindingMismatch)
    );
    let proof = claim(&mut writer, &first);
    writer
        .record_dispatch(proof, DispatchEvidence::Uncertain, 120)
        .unwrap();
    let call = ordinary_peer();
    let running = writer
        .reconcile_worker(
            &call,
            id(&first),
            &active(id(&first), "running", false),
            130,
        )
        .unwrap();
    assert_eq!(running.state(), LedgerState::Dispatched);
    let requested = writer
        .reconcile_worker(
            &call,
            id(&first),
            &cancel(id(&first), "cancel_requested"),
            140,
        )
        .unwrap();
    assert!(requested.cancel_requested());
    assert_eq!(requested.state(), LedgerState::Dispatched);
    let terminal = writer
        .reconcile_worker(&call, id(&first), &cancel(id(&first), "cancelled"), 150)
        .unwrap();
    assert!(matches!(terminal.state(), LedgerState::Terminal(_)));
    assert_eq!(
        writer.reserve(&denied, 160, 250),
        Err(LedgerError::Capacity)
    );
    let second_snapshot = writer.get(id(&second)).unwrap();
    drop(writer);

    let mut reopened = WriterSession::open_existing(&path, limit(1)).unwrap();
    assert_eq!(reopened.get(id(&second)).unwrap(), second_snapshot);
    assert_eq!(
        reopened.reserve(&first, 170, 300).unwrap(),
        ReserveOutcome::Prior(terminal)
    );
    assert_eq!(
        reopened.reserve(&denied, 170, 300),
        Err(LedgerError::Capacity)
    );
    assert_eq!(reopened.get(id(&denied)).unwrap(), None);
}

#[test]
fn recovery_walk_filters_states_orders_by_id_and_never_rewrites_rows() {
    use RecoveryDisposition::{DeliveryConfirmed, PossiblySent, Unclaimed, UnclaimedExpired};
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut writer = WriterSession::create_new(&path, limit(8)).unwrap();
    let mut expected = Vec::new();
    for number in [8, 4, 2, 6, 1, 7, 5, 3] {
        let request = fixture_binding(number, ORDINARY);
        let rid = id(&request);
        writer
            .reserve(
                &request,
                100,
                if matches!(number, 2 | 4) { 130 } else { 200 },
            )
            .unwrap();
        let disposition = match number {
            1 => Some(Unclaimed),
            2 => Some(UnclaimedExpired),
            3 => {
                let _lost = claim(&mut writer, &request);
                Some(PossiblySent)
            }
            4 => {
                assert!(matches!(
                    writer.claim(&request, 130).unwrap(),
                    ClaimOutcome::Prior(_)
                ));
                None
            }
            5 => {
                let proof = claim(&mut writer, &request);
                writer
                    .record_dispatch(proof, DispatchEvidence::Uncertain, 120)
                    .unwrap();
                Some(PossiblySent)
            }
            6 => {
                let proof = claim(&mut writer, &request);
                writer
                    .record_dispatch(
                        proof,
                        DispatchEvidence::Rejected(StartRejection::CapacityExhausted),
                        120,
                    )
                    .unwrap();
                None
            }
            7 => {
                let proof = claim(&mut writer, &request);
                writer
                    .record_dispatch(proof, DispatchEvidence::Confirmed, 120)
                    .unwrap();
                Some(DeliveryConfirmed)
            }
            8 => {
                let _claim = claim(&mut writer, &request);
                writer
                    .reconcile_worker(&ordinary_peer(), rid, &cancel(rid, "succeeded"), 120)
                    .unwrap();
                None
            }
            _ => unreachable!(),
        };
        if let Some(disposition) = disposition {
            expected.push((rid, disposition, writer.get(rid).unwrap().unwrap()));
        }
    }
    expected.sort_by_key(|row| row.0);
    drop(writer);

    let bytes = fs::read(&path).unwrap();
    let observer = probe(&path);
    let version = || {
        observer
            .pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    let mut reopened = WriterSession::open_existing(&path, limit(8)).unwrap();
    let first = reopened.recovery_page(None, limit(2), 130).unwrap();
    assert_eq!(first.next_after, Some(expected[1].0));
    let second = reopened
        .recovery_page(first.next_after, limit(2), 130)
        .unwrap();
    assert_eq!(second.next_after, Some(expected[3].0));
    let last = reopened
        .recovery_page(second.next_after, limit(2), 130)
        .unwrap();
    assert_eq!(last.next_after, None);
    let observed: Vec<_> = [first, second, last]
        .into_iter()
        .flat_map(|page| page.entries)
        .map(|entry| {
            (
                id(entry.snapshot.binding()),
                entry.disposition,
                entry.snapshot,
            )
        })
        .collect();
    assert_eq!(observed, expected);
    let past_end = reopened
        .recovery_page(Some(expected[4].0), limit(2), 130)
        .unwrap();
    assert!(past_end.entries.is_empty());
    assert_eq!(past_end.next_after, None);
    assert_eq!(version(), before);
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn recovery_caps_page_size_and_rejects_a_selected_corrupt_row() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut writer = WriterSession::create_new(&path, limit(257)).unwrap();
    let requests: Vec<_> = (1_u16..=257)
        .map(|i| format!("{i:032x}").parse::<RequestId>().unwrap())
        .collect();
    let seed = fixture_binding(1, ORDINARY);
    for rid in requests.iter().rev() {
        let source = seed.owner();
        let owner = remote_auth::RequestOwner::from_trusted_ledger(
            *rid,
            source.principal(),
            source.node().clone(),
            source.host_key(),
            ORDINARY,
        );
        let request = remote_ledger::RequestBinding::execution(
            owner,
            &remote_protocol::ShellCommand::new(super::PLAINTEXT.into()).unwrap(),
            None,
        )
        .unwrap();
        writer.reserve(&request, 100, 200).unwrap();
    }
    let first = writer.recovery_page(None, limit(u32::MAX), 130).unwrap();
    assert_eq!(first.entries.len(), 256);
    assert_eq!(first.next_after, Some(requests[255]));
    let last = writer
        .recovery_page(first.next_after, limit(u32::MAX), 130)
        .unwrap();
    assert_eq!(last.entries.len(), 1);
    assert_eq!(id(last.entries[0].snapshot.binding()), requests[256]);
    assert_eq!(last.next_after, None);

    drop(writer);
    let db = rusqlite::Connection::open(&path).unwrap();
    super::corrupt_fixture(
        &db,
        "requests_no_update",
        &format!(
            "UPDATE requests SET payload_digest='invalid fixture' WHERE request_id='{}'",
            requests[0]
        ),
    );
    drop(db);
    let original = fs::read(&path).unwrap();
    let mut reopened = WriterSession::open_existing(&path, limit(257)).unwrap();
    assert_eq!(
        reopened.recovery_page(None, limit(3), 130),
        Err(LedgerError::InvalidSchema)
    );
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn serving_and_offline_openings_are_not_interchangeable() {
    use remote_ledger::Ledger;

    let scratch = Scratch::new();
    let offline = scratch.0.join("offline.sqlite");
    let serving = scratch.ledger();
    drop(Ledger::create_new(&offline).unwrap());
    drop(WriterSession::create_new(&serving, limit(2)).unwrap());
    let original_offline = fs::read(&offline).unwrap();
    let original_serving = fs::read(&serving).unwrap();

    assert_eq!(
        WriterSession::open_existing(&offline, limit(2)).err(),
        Some(LedgerError::WrongLedger)
    );
    assert_eq!(
        Ledger::open_existing(&serving).err(),
        Some(LedgerError::WrongLedger)
    );
    assert!(Ledger::open_existing(&offline).is_ok());
    assert!(WriterSession::open_existing(&serving, limit(2)).is_ok());
    assert_eq!(fs::read(&offline).unwrap(), original_offline);
    assert_eq!(fs::read(&serving).unwrap(), original_serving);
}

#[test]
fn serving_rejects_copied_and_hardlinked_database_paths_even_with_a_sidecar() {
    let scratch = Scratch::new();
    let other_installation = Scratch::new();
    let original = scratch.ledger();
    let alias = other_installation.ledger();
    let sidecar = other_installation.0.join(LOCK);
    drop(WriterSession::create_new(&original, limit(2)).unwrap());
    let bytes = fs::read(&original).unwrap();
    fs::copy(&original, &alias).unwrap();
    assert_eq!(
        WriterSession::open_existing(&alias, limit(2)).err(),
        Some(LedgerError::Storage)
    );
    assert!(!sidecar.exists());

    // Create a genuine empty sidecar in the alternate installation.
    let alternate = other_installation.0.join("alternate.sqlite");
    drop(WriterSession::create_new(&alternate, limit(2)).unwrap());
    assert_eq!(
        WriterSession::open_existing(&alias, limit(2)).err(),
        Some(LedgerError::WrongLedger)
    );
    fs::remove_file(&alias).unwrap();
    let current = WriterSession::open_existing(&original, limit(2)).unwrap();
    fs::hard_link(&original, &alias).unwrap();
    assert!(matches!(
        WriterSession::open_existing(&alias, limit(2)).err(),
        Some(LedgerError::Storage | LedgerError::WrongLedger)
    ));
    fs::remove_file(&alias).unwrap();
    drop(current);
    assert!(WriterSession::open_existing(&original, limit(2)).is_ok());
    assert!(WriterSession::open_existing(&alternate, limit(2)).is_ok());
    assert_eq!(fs::read(&original).unwrap(), bytes);
    assert_eq!(fs::read(&sidecar).unwrap(), b"");
}

#[test]
fn restart_rejects_missing_and_nonempty_sidecars_without_repairing_them() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let sidecar = scratch.0.join(LOCK);
    let saved = scratch.0.join("saved-sidecar");
    drop(WriterSession::create_new(&path, limit(2)).unwrap());
    let original = fs::read(&path).unwrap();
    fs::rename(&sidecar, &saved).unwrap();

    assert_eq!(
        WriterSession::open_existing(&path, limit(2)).err(),
        Some(LedgerError::Storage)
    );
    assert!(!sidecar.exists());
    fs::rename(&saved, &sidecar).unwrap();
    fs::write(&sidecar, b"foreign lock contents").unwrap();
    assert_eq!(
        WriterSession::open_existing(&path, limit(2)).err(),
        Some(LedgerError::Storage)
    );
    assert_eq!(
        WriterSession::create_new(&path, limit(2)).err(),
        Some(LedgerError::Storage)
    );
    assert_eq!(fs::read(&sidecar).unwrap(), b"foreign lock contents");
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn recovery_rejects_an_unknown_state_on_the_page_after_a_cursor() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut writer = WriterSession::create_new(&path, limit(3)).unwrap();
    let requests = [1, 2, 3].map(|n| fixture_binding(n, ORDINARY));
    for request in &requests {
        writer.reserve(request, 100, 200).unwrap();
    }
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA foreign_keys=OFF;").unwrap();
    super::corrupt_fixture(
        &db,
        "request_events_no_update",
        &format!(
            "UPDATE request_events SET state='invalid_fixture_state' WHERE request_id='{}'",
            id(&requests[2])
        ),
    );
    drop(db);
    let original = fs::read(&path).unwrap();

    let first = writer.recovery_page(None, limit(2), 130).unwrap();
    assert_eq!(first.entries.len(), 2);
    assert_eq!(first.next_after, Some(id(&requests[1])));
    assert_eq!(
        writer.recovery_page(first.next_after, limit(2), 130),
        Err(LedgerError::InvalidSchema)
    );
    drop(writer);
    assert_eq!(
        WriterSession::open_existing(&path, limit(3)).err(),
        Some(LedgerError::InvalidSchema)
    );
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn writer_continuity_refuses_restored_preclaim_image_with_same_identity() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let budget = remote_ledger::WriterByteBudget {
        admission_bytes: 512 * 1024,
        database_bytes: 1024 * 1024,
        spare_bytes: std::num::NonZeroU64::new(1024 * 1024).unwrap(),
    };
    let request = fixture_binding(1, ORDINARY);
    let mut writer = WriterSession::create_bounded(&path, limit(3), budget).unwrap();
    writer.reserve(&request, 100, 200).unwrap();
    let older = writer.continuity_checkpoint().unwrap();
    let older_image = fs::read(&path).unwrap();
    let _claim = claim(&mut writer, &request);
    let latest = writer.continuity_checkpoint().unwrap();
    let latest_image = fs::read(&path).unwrap();
    assert_eq!(older.ledger_id, latest.ledger_id);
    assert_ne!(older.image_sha256, latest.image_sha256);
    drop(writer);

    fs::write(&path, &older_image).unwrap();
    assert_eq!(
        WriterSession::open_bounded_with_continuity(&path, limit(3), budget, latest).err(),
        Some(LedgerError::BindingMismatch)
    );
    assert_eq!(fs::read(&path).unwrap(), older_image);

    fs::write(&path, latest_image).unwrap();
    let mut reopened =
        WriterSession::open_bounded_with_continuity(&path, limit(3), budget, latest).unwrap();
    assert!(matches!(
        reopened.claim(&request, 120).unwrap(),
        ClaimOutcome::Prior(_)
    ));
}
