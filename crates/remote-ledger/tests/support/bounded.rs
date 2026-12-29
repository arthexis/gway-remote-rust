use super::{
    KEY, ORDINARY, Scratch, fixture_binding, fixture_owner, id, probe,
    worker_reconciliation::{ordinary_peer, reply, result},
};
use remote_ledger::{
    ClaimOutcome, LedgerError, LedgerState, RequestBinding, ReserveOutcome, WriterByteBudget,
    WriterSession,
};
use remote_protocol::{ShellCommand, TerminalState};
use std::{
    fs,
    num::{NonZeroU32, NonZeroU64},
    path::Path,
};

const RECORDS: NonZeroU32 = NonZeroU32::new(256).unwrap();
fn budget(admission_bytes: u64, database_bytes: u64) -> WriterByteBudget {
    WriterByteBudget {
        admission_bytes,
        database_bytes,
        spare_bytes: NonZeroU64::new(1024 * 1024).unwrap(),
    }
}
fn length(path: &Path) -> u64 {
    fs::metadata(path).unwrap().len()
}
fn page_size(path: &Path) -> u64 {
    u64::from(
        probe(path)
            .pragma_query_value(None, "page_size", |r| r.get::<_, u32>(0))
            .unwrap(),
    )
}
fn initial() -> Scratch {
    let dir = Scratch::new();
    drop(
        WriterSession::create_bounded(&dir.ledger(), RECORDS, budget(512 * 1024, 1024 * 1024))
            .unwrap(),
    );
    dir
}
fn finish(writer: &mut WriterSession, request: &RequestBinding) -> Result<(), LedgerError> {
    let observation = reply(
        "test-node-a",
        id(request),
        "result",
        None,
        result("succeeded"),
    );
    let row = writer.reconcile_worker(&ordinary_peer(), id(request), &observation, 102)?;
    assert_eq!(row.state(), LedgerState::Terminal(TerminalState::Succeeded));
    assert_eq!(row.legacy_exit_code(), Some(0));
    Ok(())
}

#[test]
fn reserve_checks_actual_overflow_pages_and_rolls_back_all_three_rows() {
    let dir = initial();
    let path = dir.ledger();
    let size = length(&path);
    let page = page_size(&path);
    let cap = budget(size + page - 1, size + 8 * page);
    let mut writer = WriterSession::open_bounded(&path, RECORDS, cap).unwrap();
    let first = fixture_binding(1, ORDINARY);
    writer.reserve(&first, 100, 200).unwrap();
    let large = RequestBinding::execution(
        fixture_owner(2, 1, "test-node-a", KEY, ORDINARY),
        &ShellCommand::new("x".repeat(4096)).unwrap(),
        None,
    )
    .unwrap();
    let before = fs::read(&path).unwrap();
    assert_eq!(writer.reserve(&large, 100, 200), Err(LedgerError::Capacity));
    assert_eq!(writer.get(id(&large)).unwrap(), None);
    drop(writer);
    assert_eq!(fs::read(&path).unwrap(), before);
    let db = probe(&path);
    for table in ["requests", "request_payloads", "request_events"] {
        let count: u32 = db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }
    drop(db);
    let mut wider =
        WriterSession::open_bounded(&path, RECORDS, budget(size + 4 * page, size + 8 * page))
            .unwrap();
    wider.reserve(&large, 100, 200).unwrap();
    assert!(length(&path) > cap.admission_bytes);
}

#[test]
fn invalid_whole_page_limits_and_overflow_fail_without_mutating_the_store() {
    let dir = initial();
    let path = dir.ledger();
    let size = length(&path);
    let page = page_size(&path);
    let before = fs::read(&path).unwrap();
    for cap in [
        budget(0, size + page),
        budget(page - 1, size + page),
        budget(size, size + page - 1),
        budget(size + page, size + page),
        budget(page, size - 1),
        budget(u64::MAX, u64::MAX),
    ] {
        assert!(matches!(
            WriterSession::open_bounded(&path, RECORDS, cap),
            Err(LedgerError::Capacity)
        ));
    }
    let mut overflow = budget(size, size + page);
    overflow.spare_bytes = NonZeroU64::MAX;
    let other = Scratch::new();
    assert!(matches!(
        WriterSession::create_bounded(&other.ledger(), RECORDS, overflow),
        Err(LedgerError::Capacity)
    ));
    assert!(!other.ledger().exists());
    let mut writer = WriterSession::open_bounded(&path, RECORDS, overflow).unwrap();
    assert_eq!(
        writer.reserve(&fixture_binding(1, ORDINARY), 100, 200),
        Err(LedgerError::Capacity)
    );
    drop(writer);
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn exhausted_admission_preserves_prior_binding_claim_and_terminal_receipt() {
    let dir = initial();
    let path = dir.ledger();
    let size = length(&path);
    let page = page_size(&path);
    let normal = budget(size, size + 8 * page);
    let first = fixture_binding(1, ORDINARY);
    let next = fixture_binding(2, ORDINARY);
    let mut writer = WriterSession::open_bounded(&path, RECORDS, normal).unwrap();
    writer.reserve(&first, 100, 200).unwrap();
    let prior = writer.get(id(&first)).unwrap().unwrap();
    assert!(matches!(
        WriterSession::open_bounded(&path, RECORDS, normal),
        Err(LedgerError::WriterBusy)
    ));
    drop(writer);
    let mut scarce = normal;
    scarce.spare_bytes = NonZeroU64::new(u64::MAX / 2).unwrap();
    for policy in [scarce, budget(size - 1, size + 8 * page)] {
        let mut writer = WriterSession::open_bounded(&path, RECORDS, policy).unwrap();
        assert_eq!(writer.reserve(&next, 100, 200), Err(LedgerError::Capacity));
        assert_eq!(
            writer.reserve(&first, 120, 999).unwrap(),
            ReserveOutcome::Prior(prior.clone())
        );
        assert_eq!(
            writer.reserve(&fixture_binding(1, super::PROFILED), 120, 999),
            Err(LedgerError::BindingMismatch)
        );
    }
    let mut writer = WriterSession::open_bounded(&path, RECORDS, scarce).unwrap();
    assert!(matches!(
        writer.claim(&first, 101).unwrap(),
        ClaimOutcome::Claimed(_)
    ));
    finish(&mut writer, &first).unwrap();
    drop(writer);
    let mut writer = WriterSession::open_bounded(&path, RECORDS, scarce).unwrap();
    let terminal = writer.get(id(&first)).unwrap().unwrap();
    assert_eq!(terminal.legacy_exit_code(), Some(0));
    assert_eq!(terminal.expires_at(), 200);
    let before = fs::read(&path).unwrap();
    finish(&mut writer, &first).unwrap();
    assert_eq!(
        writer.reserve(&first, 120, 999).unwrap(),
        ReserveOutcome::Prior(terminal)
    );
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn a_hard_page_failure_preserves_uncertainty_and_allows_later_reconciliation() {
    // The bundled SQLite can need multiple pages for a single tree split.
    // Bound the workload, not the precise split index or the file allocation unit.
    let dir = Scratch::new();
    let path = dir.ledger();
    let cap = budget(72 * 1024, 76 * 1024);
    let mut writer = WriterSession::create_bounded(&path, RECORDS, cap).unwrap();
    let mut admitted = Vec::new();
    for n in 1..=128 {
        let request = fixture_binding(n, ORDINARY);
        match writer.reserve(&request, 100, 200) {
            Ok(ReserveOutcome::Inserted(_)) => admitted.push(request),
            Err(LedgerError::Capacity | LedgerError::Storage) => break,
            unexpected => panic!("unexpected admission: {unexpected:?}"),
        }
    }
    assert!(length(&path) <= cap.admission_bytes);
    drop(writer);
    let mut writer = WriterSession::open_bounded(&path, RECORDS, cap).unwrap();
    for request in &admitted {
        assert!(matches!(
            writer.claim(request, 101).unwrap(),
            ClaimOutcome::Claimed(_)
        ));
        let pending = writer.get(id(request)).unwrap().unwrap();
        if let Err(error) = finish(&mut writer, request) {
            assert_eq!(error, LedgerError::Storage);
            assert!(length(&path) <= cap.database_bytes);
            drop(writer);
            let mut reopened = WriterSession::open_bounded(&path, RECORDS, cap).unwrap();
            assert_eq!(pending.state(), LedgerState::Dispatching);
            assert_eq!(pending.legacy_exit_code(), None);
            assert_eq!(reopened.get(id(request)).unwrap(), Some(pending.clone()));
            assert!(
                matches!(reopened.claim(request,103).unwrap(),ClaimOutcome::Prior(row) if row==pending)
            );
            drop(reopened);
            let mut recovered = WriterSession::open_bounded(
                &path,
                RECORDS,
                budget(cap.admission_bytes, 1024 * 1024),
            )
            .unwrap();
            finish(&mut recovered, request).unwrap();
            assert_eq!(
                recovered
                    .get(id(request))
                    .unwrap()
                    .unwrap()
                    .legacy_exit_code(),
                Some(0)
            );
            return;
        }
    }
    panic!("expected to reach the hard ceiling");
}

#[test]
fn refuse_residual_journals_wal_and_length_mismatch_without_repair() {
    let dir = initial();
    let path = dir.ledger();
    let cap = budget(512 * 1024, 1024 * 1024);
    let clean = fs::read(&path).unwrap();
    for suffix in ["-journal", "-wal", "-shm"] {
        let side = dir.0.join(format!("ledger.sqlite{suffix}"));
        fs::write(&side, b"retained").unwrap();
        assert!(WriterSession::open_bounded(&path, RECORDS, cap).is_err());
        assert_eq!(fs::read(&side).unwrap(), b"retained");
        assert_eq!(fs::read(&path).unwrap(), clean);
        fs::remove_file(side).unwrap();
    }
    let mut longer = clean.clone();
    longer.extend([0; 4096]);
    fs::write(&path, &longer).unwrap();
    assert!(WriterSession::open_bounded(&path, RECORDS, cap).is_err());
    assert_eq!(fs::read(&path).unwrap(), longer);
    fs::write(&path, clean).unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_update(None, "journal_mode", "WAL")
        .unwrap();
    let wal = fs::read(&path).unwrap();
    assert!(WriterSession::open_bounded(&path, RECORDS, cap).is_err());
    assert_eq!(fs::read(&path).unwrap(), wal);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
}

#[test]
fn provisioned_followup_space_allows_interleaved_jobs_to_drain_after_admission_closes() {
    use super::worker_reconciliation::{active, cancel};
    let dir = Scratch::new();
    let path = dir.ledger();
    let cap = budget(72 * 1024, 256 * 1024);
    let mut writer = WriterSession::create_bounded(&path, RECORDS, cap).unwrap();
    let mut admitted = Vec::new();
    for n in 1..=128 {
        let request = fixture_binding(n, ORDINARY);
        match writer.reserve(&request, 100, 200) {
            Ok(ReserveOutcome::Inserted(_)) => admitted.push(request),
            Err(LedgerError::Capacity) => break,
            unexpected => panic!("unexpected admission: {unexpected:?}"),
        }
    }
    assert!((2..128).contains(&admitted.len()));
    for request in &admitted {
        assert!(matches!(
            writer.claim(request, 101).unwrap(),
            ClaimOutcome::Claimed(_)
        ));
        let rid = id(request);
        writer
            .reconcile_worker(&ordinary_peer(), rid, &active(rid, "running", false), 102)
            .unwrap();
    }
    assert!(length(&path) > cap.admission_bytes);
    drop(writer);
    let mut writer = WriterSession::open_bounded(&path, RECORDS, cap).unwrap();
    assert_eq!(
        writer.reserve(&fixture_binding(200, ORDINARY), 103, 200),
        Err(LedgerError::Capacity)
    );
    for (index, request) in admitted.iter().enumerate().rev() {
        let rid = id(request);
        if index % 2 == 0 {
            let requested = writer
                .reconcile_worker(&ordinary_peer(), rid, &cancel(rid, "cancel_requested"), 103)
                .unwrap();
            assert!(requested.cancel_requested());
            let done = writer
                .reconcile_worker(&ordinary_peer(), rid, &cancel(rid, "cancelled"), 104)
                .unwrap();
            assert_eq!(
                done.state(),
                LedgerState::Terminal(TerminalState::Cancelled)
            );
        } else {
            finish(&mut writer, request).unwrap();
        }
    }
    assert!(length(&path) <= cap.database_bytes);
}
