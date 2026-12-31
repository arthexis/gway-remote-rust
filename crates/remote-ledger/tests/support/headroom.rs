use super::super::worker_reconciliation::{active, cancel};
use super::{
    KEY, ORDINARY, RECORDS, Scratch, budget, finish, fixture_binding, fixture_owner, id, initial,
    length, ordinary_peer, page_size, probe, reply, result,
};
use remote_ledger::{
    ClaimOutcome, DispatchEvidence, LedgerError, LedgerState, RequestBinding, ReserveOutcome,
    WorkerEvidence, WriterSession,
};
use remote_protocol::{ShellCommand, StartRejection};
use rusqlite::Connection;
use std::{
    fs, thread,
    time::{Duration, Instant},
};

// This fixture has already dropped its writer. An unrelated child in the
// test process can still briefly retain a duplicated lease before exec.
fn reopen_dropped_fixture_writer(
    mut open: impl FnMut() -> Result<WriterSession, LedgerError>,
) -> Result<WriterSession, LedgerError> {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match open() {
            Err(LedgerError::WriterBusy) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            outcome => return outcome,
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn fixture_reopen_waits_for_a_duplicated_writer_lease_to_close() {
    let dir = initial();
    let path = dir.ledger();
    let caps = budget(512 * 1024, 1024 * 1024);
    let lease = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path.with_file_name(".remote-ledger-writer.lock"))
        .unwrap();
    lease.try_lock().unwrap();
    let mut inherited = Some(lease.try_clone().unwrap());
    drop(lease);

    let mut attempts = 0;
    let writer = reopen_dropped_fixture_writer(|| {
        attempts += 1;
        let outcome = WriterSession::open_bounded(&path, RECORDS, caps);
        if let Some(lease) = inherited.take() {
            assert!(matches!(outcome, Err(LedgerError::WriterBusy)));
            drop(lease);
        }
        outcome
    })
    .unwrap();
    assert!(attempts >= 2);
    assert!(matches!(
        WriterSession::open_bounded(&path, RECORDS, caps),
        Err(LedgerError::WriterBusy)
    ));
    drop(writer);
}

fn repack(dir: &Scratch, page: u32) {
    let db = Connection::open(dir.ledger()).unwrap();
    db.pragma_update(None, "page_size", page).unwrap();
    db.execute_batch("VACUUM").unwrap();
    drop(db);
    assert_eq!(page_size(&dir.ledger()), u64::from(page));
}

#[test]
fn original_pressure_case_closes_admission_before_the_first_lost_result() {
    let dir = initial();
    repack(&dir, 4096);
    let path = dir.ledger();
    let base = length(&path);
    let caps = budget(base + 8192, base + 12288);
    let mut writer = WriterSession::open_bounded(&path, RECORDS, caps).unwrap();
    let mut admitted = Vec::new();
    for n in 1..=37 {
        let req = fixture_binding(n, ORDINARY);
        match writer.reserve(&req, 100, 200) {
            Ok(ReserveOutcome::Inserted(_)) => admitted.push(req),
            Err(LedgerError::Capacity) => {
                assert_eq!(writer.get(id(&req)).unwrap(), None);
                break;
            }
            other => panic!("unexpected admission: {other:?}"),
        }
    }
    assert!(admitted.len() < 37);
    // Preserve the original three-page margin relative to the fresh schema.
    assert_eq!(admitted.len(), 1);
    drop(writer);
    let mut writer = WriterSession::open_bounded(&path, RECORDS, caps).unwrap();
    for req in &admitted {
        assert!(matches!(
            writer.claim(req, 101).unwrap(),
            ClaimOutcome::Claimed(_)
        ));
        finish(&mut writer, req).unwrap();
    }
    assert!(length(&path) <= caps.database_bytes);
}

#[test]
fn a_late_code_after_expiry_releases_the_last_pending_observation_across_reopen() {
    let dir = initial();
    repack(&dir, 4096);
    let path = dir.ledger();
    let size = length(&path);
    // Three spare pages leave ten modeled cells after the split allowance.
    let caps = budget(size, size + 3 * 4096);
    let mut writer = WriterSession::open_bounded(&path, RECORDS, caps).unwrap();
    let req = fixture_binding(1, ORDINARY);
    let rid = id(&req);
    let deferred = RequestBinding::execution_with_become(
        fixture_owner(2, 1, "test-node-a", KEY, ORDINARY),
        &ShellCommand::new("synthetic".into()).unwrap(),
        None,
        true,
    )
    .unwrap();
    let next = fixture_binding(3, ORDINARY);
    writer.reserve(&req, 100, 200).unwrap();
    writer.reserve(&deferred, 100, 200).unwrap();
    let ClaimOutcome::Claimed(claim) = writer.claim(&req, 101).unwrap() else {
        panic!("missing claim")
    };
    writer
        .record_dispatch(claim, DispatchEvidence::Uncertain, 102)
        .unwrap();
    let call = ordinary_peer();
    let mut expired = result("cancelled");
    expired["truncated"] = true.into();
    expired["result_available"] = false.into();
    expired["reason"] = "result_expired".into();
    for (time, observation) in [
        (103, active(rid, "queued", false)),
        (104, active(rid, "running", false)),
        (105, cancel(rid, "cancel_requested")),
        (106, cancel(rid, "cancelled")),
        (
            107,
            reply("test-node-a", rid, "result", None, result("cancelled")),
        ),
        (108, reply("test-node-a", rid, "result", None, expired)),
    ] {
        writer
            .reconcile_worker(&call, rid, &observation, time)
            .unwrap();
    }
    drop(writer);
    let mut writer = WriterSession::open_bounded(&path, RECORDS, caps).unwrap();
    let before = writer.get(rid).unwrap().unwrap();
    assert_eq!(before.worker_evidence(), WorkerEvidence::TerminalExpired);
    assert!(before.cancel_requested());
    assert_eq!(before.legacy_exit_code(), None);
    assert_eq!(writer.reserve(&next, 109, 300), Err(LedgerError::Capacity));
    assert_eq!(
        writer.reserve(&req, 109, 300).unwrap(),
        ReserveOutcome::Prior(before)
    );
    let mut fields = result("cancelled");
    fields["exit_code"] = i32::MIN.into();
    let late = reply("test-node-a", rid, "result", None, fields);
    let row = writer.reconcile_worker(&call, rid, &late, 110).unwrap();
    assert_eq!(row.legacy_exit_code(), Some(i32::MIN));
    assert_eq!(row.worker_evidence(), WorkerEvidence::TerminalExpired);
    assert_eq!(
        writer.reconcile_worker(&call, rid, &late, 111).unwrap(),
        row
    );
    drop(writer);
    let mut writer = WriterSession::open_bounded(&path, RECORDS, caps).unwrap();
    assert!(matches!(
        writer.reserve(&next, 112, 300).unwrap(),
        ReserveOutcome::Inserted(_)
    ));
    drop(writer);
    let events: u32 = probe(&path)
        .query_row(
            "SELECT count(*) FROM request_events WHERE request_id=?1",
            [rid.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(events, 10);
}

#[test]
fn interleaved_claims_drain_after_restart_with_mixed_payload_and_page_sizes() {
    for page in [512, 1024, 4096, 8192] {
        let dir = initial();
        repack(&dir, page);
        let path = dir.ledger();
        let hard = length(&path) + 96 * 1024;
        let caps = budget(hard - u64::from(page), hard);
        let mut writer =
            reopen_dropped_fixture_writer(|| WriterSession::open_bounded(&path, RECORDS, caps))
                .unwrap();
        let mut jobs = Vec::new();
        for n in 1..=64 {
            let bytes = match n % 3 {
                0 => 4096,
                1 => 17,
                _ => 731,
            };
            let req = RequestBinding::execution(
                fixture_owner(n, 1, "test-node-a", KEY, ORDINARY),
                &ShellCommand::new("z".repeat(bytes)).unwrap(),
                None,
            )
            .unwrap();
            match writer.reserve(&req, 100, 1000) {
                Ok(ReserveOutcome::Inserted(_)) => jobs.push(req),
                Err(LedgerError::Capacity) => {
                    assert_eq!(writer.get(id(&req)).unwrap(), None);
                    break;
                }
                other => panic!("page {page}: {other:?}"),
            }
        }
        assert!((2..64).contains(&jobs.len()), "page {page}");
        for req in &jobs {
            let ClaimOutcome::Claimed(claim) = writer.claim(req, 101).unwrap() else {
                panic!("missing claim")
            };
            writer
                .record_dispatch(claim, DispatchEvidence::Uncertain, 102)
                .unwrap();
        }
        drop(writer);
        let mut writer =
            reopen_dropped_fixture_writer(|| WriterSession::open_bounded(&path, RECORDS, caps))
                .unwrap();
        let call = ordinary_peer();
        for (index, req) in jobs.iter().enumerate().rev() {
            let rid = id(req);
            assert!(matches!(
                writer.claim(req, 103).unwrap(),
                ClaimOutcome::Prior(_)
            ));
            writer
                .reconcile_worker(&call, rid, &active(rid, "queued", false), 104)
                .unwrap();
            writer
                .reconcile_worker(&call, rid, &active(rid, "running", false), 105)
                .unwrap();
            let terminal = if index % 2 == 0 {
                writer
                    .reconcile_worker(&call, rid, &cancel(rid, "cancel_requested"), 106)
                    .unwrap();
                cancel(rid, "cancelled")
            } else {
                reply("test-node-a", rid, "result", None, result("succeeded"))
            };
            let row = writer.reconcile_worker(&call, rid, &terminal, 107).unwrap();
            assert!(matches!(row.state(), LedgerState::Terminal(_)));
            assert_eq!(row.cancel_requested(), index % 2 == 0);
            assert_eq!(
                writer.reserve(req, 108, 2000).unwrap(),
                ReserveOutcome::Prior(row)
            );
        }
        assert!(length(&path) <= hard);
    }
}

#[test]
fn proven_non_dispatch_reopens_admission_without_erasing_prior_ids() {
    for expired in [false, true] {
        let dir = initial();
        repack(&dir, 4096);
        let path = dir.ledger();
        let size = length(&path);
        let caps = budget(size, size + 3 * 4096);
        let mut writer = WriterSession::open_bounded(&path, RECORDS, caps).unwrap();
        let first = fixture_binding(1, ORDINARY);
        let next = fixture_binding(2, ORDINARY);
        writer.reserve(&first, 100, 200).unwrap();
        let before = fs::read(&path).unwrap();
        assert_eq!(writer.reserve(&next, 100, 200), Err(LedgerError::Capacity));
        assert_eq!(fs::read(&path).unwrap(), before);
        let denied = if expired {
            let ClaimOutcome::Prior(row) = writer.claim(&first, 200).unwrap() else {
                panic!("expired claim")
            };
            row
        } else {
            let ClaimOutcome::Claimed(claim) = writer.claim(&first, 101).unwrap() else {
                panic!("missing claim")
            };
            writer
                .record_dispatch(
                    claim,
                    DispatchEvidence::Rejected(StartRejection::CapacityExhausted),
                    102,
                )
                .unwrap()
        };
        assert!(matches!(
            writer.reserve(&next, 201, 300).unwrap(),
            ReserveOutcome::Inserted(_)
        ));
        assert_eq!(
            writer.reserve(&first, 202, 400).unwrap(),
            ReserveOutcome::Prior(denied)
        );
    }
}
