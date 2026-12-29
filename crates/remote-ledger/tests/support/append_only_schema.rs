use super::{
    ORDINARY, Scratch, claim, corrupt_fixture, expect_prior, fixture_binding, id, probe, reserve,
    worker_reconciliation::{active, cancel, ordinary_peer},
};
use remote_ledger::{DispatchEvidence, Ledger, LedgerError, ReserveOutcome, WriterSession};
use rusqlite::{Connection, ErrorCode};
use std::{fs, num::NonZeroU32};

#[test]
fn schema_guards_immutable_tables_and_requires_sequential_referenced_events() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut ledger = Ledger::create_new(&path).unwrap();
    let binding = fixture_binding(1, ORDINARY);
    reserve(&mut ledger, &binding);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=OFF;")
        .unwrap();
    let before = fs::read(&path).unwrap();
    for sql in [
        "UPDATE requests SET created_at=77",
        "DELETE FROM requests",
        "REPLACE INTO requests SELECT * FROM requests",
        "UPDATE request_events SET observed_at=110",
        "DELETE FROM request_events",
        "REPLACE INTO request_events SELECT * FROM request_events",
        "UPDATE request_states SET code='fixture' WHERE code='uncertain'",
        "REPLACE INTO request_states VALUES ('uncertain')",
        "DELETE FROM profile_definitions",
        "REPLACE INTO profile_definitions SELECT 'fixture-other-id',profile,wire_version,runtime_seconds,wire_memory_bytes,effective_memory_bytes FROM profile_definitions WHERE profile_id='standard-v2'",
        "REPLACE INTO worker_evidence_kinds VALUES ('fixture-other-rank',1)",
        "INSERT INTO request_events(request_id,event_no,state,worker_evidence,cancel_requested,observed_at,origin) SELECT request_id,3,'dispatching','none',0,110,'dispatch' FROM requests",
    ] {
        let result = db.execute(sql, []);
        assert!(
            matches!(result, Err(ref err) if err.sqlite_error_code() == Some(ErrorCode::ConstraintViolation)),
            "{sql}: {result:?}"
        );
    }
    for sql in [
        "INSERT INTO request_events(request_id,event_no,state,worker_evidence,cancel_requested,observed_at,origin) VALUES ('fixture-orphan',1,'reserved','none',0,100,'reservation')",
        "INSERT INTO request_events(request_id,event_no,state,worker_evidence,cancel_requested,observed_at,origin) SELECT request_id,2,'fixture-missing-state','none',0,110,'dispatch' FROM requests",
        "INSERT INTO request_events(request_id,event_no,state,worker_evidence,cancel_requested,observed_at,origin) SELECT request_id,2,'dispatching','none',0,110,'fixture-origin' FROM requests",
        "INSERT INTO requests VALUES ('fixture-profile','p','n','k','profiled','d',100,200,'fixture-profile',0,0)",
    ] {
        let result = db.execute(sql, []);
        assert!(
            matches!(result, Err(rusqlite::Error::SqliteFailure(ref err, _)) if err.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY),
            "{sql}: {result:?}"
        );
    }
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn history_and_current_are_views_of_the_same_append_only_lifecycle() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut submitter = Ledger::create_new(&path).unwrap();
    let mut observer = Ledger::open_existing(&path).unwrap();
    let binding = fixture_binding(1, ORDINARY);
    let rid = id(&binding);
    let initial = reserve(&mut submitter, &binding);
    let lease = claim(&mut submitter, &binding, 110);
    let call = ordinary_peer();
    observer
        .reconcile_worker(&call, rid, &active(rid, "running", false), 120)
        .unwrap();
    observer
        .reconcile_worker(&call, rid, &cancel(rid, "cancel_requested"), 130)
        .unwrap();
    let evidence = observer
        .reconcile_worker(&call, rid, &cancel(rid, "cancelled"), 140)
        .unwrap();
    let bytes = fs::read(&path).unwrap();
    assert_eq!(
        submitter
            .record_dispatch(lease, DispatchEvidence::Uncertain, 150)
            .unwrap(),
        evidence
    );
    assert_eq!(
        submitter.reserve(&binding, 160, 260).unwrap(),
        ReserveOutcome::Prior(evidence.clone())
    );
    assert_eq!(
        observer
            .reconcile_worker(&call, rid, &cancel(rid, "cancelled"), 170)
            .unwrap(),
        evidence
    );
    expect_prior(&mut observer, &binding, 180, &evidence);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(evidence.expires_at(), initial.expires_at());

    let db = probe(&path);
    for view in ["request_current", "request_history"] {
        let object: (String, i64) = db
            .query_row(
                "SELECT type,rootpage FROM sqlite_schema WHERE name=?1",
                [view],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(object, ("view".into(), 0));
    }
    let mut stmt = db.prepare(
        "SELECT event_no,state,worker_evidence,cancel_requested,observed_at,origin FROM request_history WHERE request_id=?1 ORDER BY event_no"
    ).unwrap();
    let history = stmt
        .query_map([rid.to_string()], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<(i64, String, String, i64, i64, String)>, _>>()
        .unwrap();
    let expected = [
        (1, "reserved", "none", 0, 100, "reservation"),
        (2, "dispatching", "none", 0, 110, "dispatch"),
        (3, "dispatched", "running", 0, 120, "worker"),
        (4, "dispatched", "running", 1, 130, "worker"),
        (5, "cancelled", "terminal_status", 1, 140, "worker"),
    ]
    .map(|(seq, state, evidence, cancelled, at, origin)| {
        (
            seq,
            state.into(),
            evidence.into(),
            cancelled,
            at,
            origin.into(),
        )
    });
    assert_eq!(history, expected);
    let current: (i64, String, i64, String) = db
        .query_row(
            "SELECT event_no,state,updated_at,origin FROM request_current WHERE request_id=?1",
            [rid.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(current, (5, "cancelled".into(), 140, "worker".into()));
}

#[test]
fn missing_or_nonconsecutive_history_is_not_silently_hidden() {
    for erase_initial in [true, false] {
        let scratch = Scratch::new();
        let path = scratch.ledger();
        let limit = NonZeroU32::new(3).unwrap();
        let mut writer = WriterSession::create_new(&path, limit).unwrap();
        let binding = fixture_binding(1, ORDINARY);
        let rid = id(&binding);
        writer.reserve(&binding, 100, 200).unwrap();
        if !erase_initial {
            let _ = writer.claim(&binding, 110).unwrap();
        }
        let db = Connection::open(&path).unwrap();
        if erase_initial {
            corrupt_fixture(
                &db,
                "request_events_no_delete",
                "DELETE FROM request_events",
            );
            let visible: (String, Option<i64>) = db
                .query_row(
                    "SELECT request_id,event_no FROM request_current",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(visible, (rid.to_string(), None));
            assert_eq!(writer.get(rid), Err(LedgerError::InvalidSchema));
            assert_eq!(
                writer.recovery_page(None, limit, 150),
                Err(LedgerError::InvalidSchema)
            );
        } else {
            corrupt_fixture(
                &db,
                "request_events_no_update",
                "UPDATE request_events SET event_no=3 WHERE event_no=2",
            );
        }
        drop((writer, db));
        let before = fs::read(&path).unwrap();
        assert_eq!(
            WriterSession::open_existing(&path, limit).err(),
            Some(LedgerError::InvalidSchema)
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[test]
fn recovery_view_supports_an_indexed_seek_past_the_cursor() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    drop(Ledger::create_new(&path).unwrap());
    let db = probe(&path);
    let mut stmt = db
        .prepare(
            "EXPLAIN QUERY PLAN SELECT request_id FROM request_current WHERE request_id > ?1
         AND (state IS NULL OR state NOT IN ('expired_before_dispatch','capacity_exhausted',
         'capacity_or_admission','succeeded','failed','cancelled','timed_out','unknown'))
         ORDER BY request_id LIMIT ?2",
        )
        .unwrap();
    let plan = stmt
        .query_map(
            rusqlite::params![id(&fixture_binding(1, ORDINARY)).to_string(), 257],
            |row| row.get::<_, String>(3),
        )
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        plan.iter()
            .any(|step| step.starts_with("SEARCH r ") && step.contains("(request_id>?)")),
        "{plan:?}"
    );
    assert!(
        !plan.iter().any(|step| step.contains("USE TEMP B-TREE")),
        "{plan:?}"
    );
}

#[test]
fn replace_cannot_target_a_physical_row_identifier_with_recursion_disabled() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut ledger = Ledger::create_new(&path).unwrap();
    let first = fixture_binding(1, ORDINARY);
    let second = fixture_binding(2, ORDINARY);
    let original_first = reserve(&mut ledger, &first);
    let original_second = reserve(&mut ledger, &second);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=OFF;")
        .unwrap();
    let before = fs::read(&path).unwrap();
    let result = db.execute(
        "REPLACE INTO request_events(rowid,request_id,event_no,state,worker_evidence,cancel_requested,observed_at,origin)
         SELECT rowid,?1,2,'dispatching','none',0,110,'dispatch' FROM request_events WHERE request_id=?2",
        [id(&second).to_string(), id(&first).to_string()],
    );
    assert!(
        result.is_err(),
        "a replacement via physical rowid succeeded"
    );
    assert_eq!(ledger.get(id(&first)).unwrap(), Some(original_first));
    assert_eq!(ledger.get(id(&second)).unwrap(), Some(original_second));
    let rowid_tables: i64 = db
        .query_row(
            "SELECT count(*) FROM pragma_table_list WHERE schema='main' AND type='table'
         AND name NOT LIKE 'sqlite_%' AND (wr=0 OR strict=0)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rowid_tables, 0);
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn opening_rejects_fabricated_initial_event_even_with_exact_ddl_restored() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let mut ledger = Ledger::create_new(&path).unwrap();
    reserve(&mut ledger, &fixture_binding(1, ORDINARY));
    drop(ledger);
    let db = Connection::open(&path).unwrap();
    corrupt_fixture(
        &db,
        "request_events_no_update",
        "UPDATE request_events SET state='dispatched' WHERE event_no=1",
    );
    drop(db);

    let original = fs::read(&path).unwrap();
    assert_eq!(
        Ledger::open_existing(&path).err(),
        Some(LedgerError::InvalidSchema)
    );
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn opening_rejects_out_of_order_events_and_contradictory_terminal_states() {
    for (trigger, sql) in [
        (
            "request_events_no_update",
            "UPDATE request_events SET observed_at=125 WHERE event_no=3",
        ),
        (
            "events_append",
            "INSERT INTO request_events(request_id,event_no,state,worker_evidence,cancel_requested,observed_at,origin) SELECT request_id,4,'failed','terminal_status',0,160,'worker' FROM requests",
        ),
    ] {
        let scratch = Scratch::new();
        let path = scratch.ledger();
        let mut ledger = Ledger::create_new(&path).unwrap();
        let binding = fixture_binding(1, ORDINARY);
        let rid = id(&binding);
        reserve(&mut ledger, &binding);
        let _proof = claim(&mut ledger, &binding, 130);
        ledger
            .reconcile_worker(&ordinary_peer(), rid, &cancel(rid, "cancelled"), 150)
            .unwrap();
        drop(ledger);
        // Ensure each otherwise-identical store is accepted before corrupting its history.
        drop(Ledger::open_existing(&path).unwrap());

        let db = Connection::open(&path).unwrap();
        corrupt_fixture(&db, trigger, sql);
        drop(db);
        let original = fs::read(&path).unwrap();
        assert_eq!(
            Ledger::open_existing(&path).err(),
            Some(LedgerError::InvalidSchema),
            "{sql}"
        );
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}
