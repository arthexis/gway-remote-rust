use super::{ORDINARY, Scratch, fixture_binding, id};
use remote_ledger::{ClaimOutcome, LedgerError, LedgerState, LinuxRecovery, WriterSession};
use remote_protocol::{ResultObservation, TerminalState};
use remote_runtime::linux::{Cancel, StopRequest};
use std::{
    process::{Command, Stdio},
    time::{Duration, Instant},
};

// A concurrently forked fixture can briefly carry the inherited lock
// descriptor until exec closes it. Treat Busy as transient in the tests.
fn reopen(path: &std::path::Path, limit: std::num::NonZeroU32) -> WriterSession {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match WriterSession::open_existing(path, limit) {
            Ok(writer) => return writer,
            Err(LedgerError::WriterBusy) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5))
            }
            Err(error) => panic!("reopen failed: {error}"),
        }
    }
}

fn sleep() -> Command {
    let mut command = Command::new("/bin/sleep");
    command
        .arg("30")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

#[test]
fn observed_exit_is_durable_and_cannot_launch_again() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let limit = 16.try_into().unwrap();
    let mut writer = WriterSession::create_new(&path, limit).unwrap();
    let binding = fixture_binding(1, ORDINARY);
    let ClaimOutcome::Claimed(claim) = writer.reserve_and_claim(&binding, 100, 200).unwrap() else {
        panic!("new claim")
    };
    let execution = writer
        .launch_linux(claim, Command::new("/bin/sh").args(["-c", "exit 17"]), 101)
        .unwrap();
    drop(writer);
    let exit = execution
        .wait(
            Instant::now() + Duration::from_secs(3),
            &Cancel::new().unwrap(),
        )
        .unwrap();
    let mut writer = reopen(&path, limit);
    let observation = exit.persist(&mut writer, 102).unwrap();
    assert!(matches!(
        observation,
        ResultObservation::Terminal {
            state: TerminalState::Failed,
            exit_code: Some(17),
            ..
        }
    ));
    drop(writer);
    let mut writer = reopen(&path, limit);
    let recovery = writer.recover_linux(id(&binding), 103).unwrap();
    assert_eq!(recovery.receipt(), Some(observation));
    let LinuxRecovery::Exited(stored) = recovery else {
        panic!("durable exit")
    };
    assert_eq!(stored.code, Some(17));
    assert_eq!(stored.signal, None);
    assert_eq!(stored.stop_requested, None);
    assert!(matches!(
        writer.reserve_and_claim(&binding, 103, 203).unwrap(),
        ClaimOutcome::Prior(_)
    ));
}

#[test]
fn reattach_proves_liveness_then_lost_wait_evidence_stays_uncertain() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let limit = 16.try_into().unwrap();
    let mut writer = WriterSession::create_new(&path, limit).unwrap();
    let binding = fixture_binding(1, ORDINARY);
    let ClaimOutcome::Claimed(claim) = writer.reserve_and_claim(&binding, 100, 200).unwrap() else {
        panic!("new claim")
    };
    let execution = writer.launch_linux(claim, &mut sleep(), 101).unwrap();
    drop(writer);
    let mut writer = reopen(&path, limit);
    let LinuxRecovery::Active(handle) = writer.recover_linux(id(&binding), 102).unwrap() else {
        panic!("verified live child")
    };
    assert!(!handle.exited().unwrap());
    drop(execution);
    assert!(handle.exited().unwrap());
    drop(writer);
    let mut writer = reopen(&path, limit);
    assert!(matches!(
        writer.recover_linux(id(&binding), 103).unwrap(),
        LinuxRecovery::Uncertain
    ));
    let ClaimOutcome::Prior(row) = writer.reserve_and_claim(&binding, 104, 204).unwrap() else {
        panic!("no redispatch")
    };
    assert_eq!(row.state(), LedgerState::Uncertain);
    assert_eq!(row.legacy_exit_code(), None);
}

#[test]
fn stop_reason_is_durable_and_independent_of_signal_and_code() {
    for (stop, terminal) in [
        (StopRequest::Cancellation, TerminalState::Cancelled),
        (StopRequest::Deadline, TerminalState::TimedOut),
    ] {
        let scratch = Scratch::new();
        let path = scratch.ledger();
        let limit = 16.try_into().unwrap();
        let mut writer = WriterSession::create_new(&path, limit).unwrap();
        let binding = fixture_binding(1, ORDINARY);
        let ClaimOutcome::Claimed(claim) = writer.reserve_and_claim(&binding, 100, 200).unwrap()
        else {
            panic!("new claim")
        };
        let execution = writer.launch_linux(claim, &mut sleep(), 101).unwrap();
        let cancel = Cancel::new().unwrap();
        let deadline = if stop == StopRequest::Cancellation {
            cancel.request().unwrap();
            Instant::now() + Duration::from_secs(3)
        } else {
            Instant::now()
        };
        let exit = execution.wait(deadline, &cancel).unwrap();
        assert!(
            matches!(exit.persist(&mut writer,102).unwrap(),ResultObservation::Terminal{state,exit_code:None,..} if state==terminal)
        );
        drop(writer);
        let mut writer = reopen(&path, limit);
        let LinuxRecovery::Exited(exit) = writer.recover_linux(id(&binding), 103).unwrap() else {
            panic!("durable exit")
        };
        assert_eq!(exit.signal, Some(9));
        assert_eq!(exit.code, None);
        assert_eq!(exit.stop_requested, Some(stop));
    }
}

#[test]
fn wrong_store_and_expired_claim_do_not_start_a_process() {
    let first = Scratch::new();
    let second = Scratch::new();
    let limit = 16.try_into().unwrap();
    let mut a = WriterSession::create_new(&first.ledger(), limit).unwrap();
    let mut b = WriterSession::create_new(&second.ledger(), limit).unwrap();
    let marker = first.ledger().with_extension("invoked");
    let mut command = Command::new("/bin/sh");
    command.args(["-c", r#": > "$1""#, "fixture"]).arg(&marker);
    let binding = fixture_binding(1, ORDINARY);
    let ClaimOutcome::Claimed(claim) = a.reserve_and_claim(&binding, 100, 200).unwrap() else {
        panic!("missing claim");
    };
    assert!(matches!(
        b.launch_linux(claim, &mut command, 101),
        Err(remote_ledger::LinuxRuntimeError::Ledger(
            LedgerError::WrongLedger
        ))
    ));
    let ClaimOutcome::Claimed(claim) = b.reserve_and_claim(&binding, 100, 200).unwrap() else {
        panic!("missing claim in second store");
    };
    assert!(matches!(
        b.launch_linux(claim, &mut command, 200),
        Err(remote_ledger::LinuxRuntimeError::Ledger(
            LedgerError::InvalidTransition
        ))
    ));
    assert!(!marker.exists());
    for writer in [&mut a, &mut b] {
        assert!(matches!(
            writer.recover_linux(id(&binding), 201).unwrap(),
            LinuxRecovery::Uncertain
        ));
        assert!(matches!(
            writer.reserve_and_claim(&binding, 202, 300).unwrap(),
            ClaimOutcome::Prior(_)
        ));
    }
}

#[test]
fn native_evidence_links_dispatch_and_exit_and_stays_out_of_views() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let limit = 16.try_into().unwrap();
    let binding = fixture_binding(1, ORDINARY);
    let request = id(&binding);
    let mut writer = WriterSession::create_new(&path, limit).unwrap();
    let ClaimOutcome::Claimed(claim) = writer.reserve_and_claim(&binding, 100, 200).unwrap() else {
        panic!("missing claim");
    };
    let execution = writer
        .launch_linux(claim, &mut Command::new("/bin/true"), 101)
        .unwrap();
    execution
        .wait(
            Instant::now() + Duration::from_secs(5),
            &Cancel::new().unwrap(),
        )
        .unwrap()
        .persist(&mut writer, 102)
        .unwrap();
    drop(writer);
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute_batch("PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=OFF;")
        .unwrap();
    let mut query = connection
        .prepare(
            "SELECT origin, state, identity_json IS NOT NULL, exit_code
         FROM linux_process_evidence JOIN request_events USING(request_id,event_no)
         WHERE request_id=?1 ORDER BY event_no",
        )
        .unwrap();
    let facts = query
        .query_map([request.to_string()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
                r.get::<_, Option<i32>>(3)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        facts,
        vec![
            ("dispatch".into(), "dispatched".into(), true, None),
            ("worker".into(), "succeeded".into(), false, Some(0))
        ]
    );
    for recursive in [false, true] {
        connection
            .pragma_update(None, "recursive_triggers", recursive)
            .unwrap();
        for sql in [
            "INSERT OR REPLACE INTO linux_process_evidence SELECT request_id,event_no,'{}',NULL,NULL,NULL FROM linux_process_evidence WHERE identity_json IS NOT NULL",
            "INSERT OR REPLACE INTO linux_process_evidence SELECT request_id,event_no,NULL,exit_code,signal,'deadline' FROM linux_process_evidence WHERE identity_json IS NULL",
            "INSERT INTO linux_process_evidence SELECT request_id,event_no,'{}',NULL,NULL,NULL FROM linux_process_evidence WHERE identity_json IS NOT NULL ON CONFLICT(request_id,event_no) DO UPDATE SET identity_json=excluded.identity_json",
            "UPDATE linux_process_evidence SET exit_code=8 WHERE identity_json IS NULL",
            "DELETE FROM linux_process_evidence",
        ] {
            assert!(connection.execute(sql, []).is_err(), "{sql}");
        }
    }
    for view in ["request_current", "request_history"] {
        assert!(
            connection
                .prepare(&format!(
                    "SELECT identity_json,signal,stop_request FROM {view}"
                ))
                .is_err()
        );
    }
    let problems: u32 = connection
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(problems, 0);
}

#[test]
fn legacy_schema_requires_explicit_migration_and_open_keeps_bytes() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let limit = 16.try_into().unwrap();
    let mut writer = WriterSession::create_new(&path, limit).unwrap();
    let binding = fixture_binding(1, ORDINARY);
    writer.reserve_and_claim(&binding, 100, 200).unwrap();
    drop(writer);

    // Schema 10 adds one table and its own indexes and triggers. Dropping
    // that table and restoring the marker gives the previous physical shape.
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP TABLE linux_process_evidence; PRAGMA user_version=9;")
        .unwrap();
    drop(db);
    let before = std::fs::read(&path).unwrap();
    assert!(matches!(
        WriterSession::open_existing(&path, limit),
        Err(LedgerError::InvalidSchema)
    ));
    assert!(std::fs::read(&path).unwrap() == before);
}

#[test]
fn recovered_linux_receipt_does_not_reopen_expired_output() {
    use super::worker_reconciliation::{reply, result};
    use remote_ledger::WorkerEvidence;

    for expire_first in [false, true] {
        let scratch = Scratch::new();
        let path = scratch.ledger();
        let limit = 16.try_into().unwrap();
        let binding = fixture_binding(1, ORDINARY);
        let request = id(&binding);
        let mut writer = WriterSession::create_new(&path, limit).unwrap();
        let ClaimOutcome::Claimed(claim) = writer.reserve_and_claim(&binding, 100, 200).unwrap()
        else {
            panic!("missing claim");
        };
        let completion = writer
            .launch_linux(claim, &mut Command::new("/bin/true"), 101)
            .unwrap()
            .wait(
                Instant::now() + Duration::from_secs(5),
                &Cancel::new().unwrap(),
            )
            .unwrap();
        let mut pending = Some(completion);
        if !expire_first {
            pending.take().unwrap().persist(&mut writer, 102).unwrap();
        }

        let node = binding.owner().node().as_str();
        let terminal = TerminalState::Succeeded;
        let mut expired = result("succeeded");
        expired["truncated"] = true.into();
        expired["exit_code"] = serde_json::Value::Null;
        expired["result_available"] = false.into();
        expired["reason"] = "result_expired".into();
        writer
            .reconcile_local(
                &binding,
                &reply(node, request, "result", None, expired),
                103,
            )
            .unwrap();
        if let Some(completion) = pending {
            assert_eq!(
                writer.recover_linux(request, 103).unwrap().receipt(),
                Some(ResultObservation::Expired { state: terminal })
            );
            assert_eq!(
                completion.persist(&mut writer, 104).unwrap(),
                ResultObservation::Expired { state: terminal }
            );
        }
        let mut late = result("succeeded");
        late["stdout"] = "synthetic late output".into();
        writer
            .reconcile_local(&binding, &reply(node, request, "result", None, late), 104)
            .unwrap();
        drop(writer);

        let mut writer = reopen(&path, limit);
        let recovered = writer.recover_linux(request, 105).unwrap();
        assert_eq!(
            recovered.receipt(),
            Some(ResultObservation::Expired { state: terminal })
        );
        let stored = writer.get(request).unwrap().unwrap();
        assert_eq!(stored.worker_evidence(), WorkerEvidence::TerminalExpired);
        assert_eq!(stored.legacy_exit_code(), Some(0));
        assert!(matches!(
            writer.reserve_and_claim(&binding, 106, 206).unwrap(),
            ClaimOutcome::Prior(_)
        ));
        drop(writer);
        // This uses a different event number and collides only on the
        // partial exit index. The referenced event is otherwise valid.
        if !expire_first {
            let db = rusqlite::Connection::open(&path).unwrap();
            db.pragma_update(None, "foreign_keys", true).unwrap();
            for recursive in [false, true] {
                db.pragma_update(None, "recursive_triggers", recursive)
                    .unwrap();
                for sql in [
                    "INSERT OR REPLACE INTO linux_process_evidence
                     SELECT request_id,event_no,NULL,0,NULL,'deadline' FROM request_current WHERE request_id=?1",
                    "INSERT INTO linux_process_evidence
                     SELECT request_id,event_no,NULL,0,NULL,'deadline' FROM request_current WHERE request_id=?1
                     ON CONFLICT DO UPDATE SET stop_request=excluded.stop_request",
                ] {
                    let rejected = db.execute(sql,[request.to_string()]).unwrap_err();
                    assert!(rejected.to_string().contains("immutable ledger row"));
                }
            }
            let events: Vec<(u32, Option<String>)> = db
                .prepare("SELECT event_no,stop_request FROM linux_process_evidence WHERE request_id=?1 ORDER BY event_no")
                .unwrap()
                .query_map([request.to_string()], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .collect::<Result<_,_>>()
                .unwrap();
            assert_eq!(events, vec![(3, None), (4, None)]);
        }
    }
}

#[test]
fn expired_signal_evidence_attaches_without_reopening_or_appending_status() {
    use super::worker_reconciliation::{reply, result};
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let limit = 16.try_into().unwrap();
    let binding = fixture_binding(1, ORDINARY);
    let request = id(&binding);
    let terminal = TerminalState::Failed;
    let mut writer = WriterSession::create_new(&path, limit).unwrap();
    let ClaimOutcome::Claimed(claim) = writer.reserve_and_claim(&binding, 100, 200).unwrap() else {
        panic!("missing claim");
    };
    let mut command = Command::new("/bin/sh");
    command.args(["-c", r#"kill -TERM "$$""#]);
    let completion = writer
        .launch_linux(claim, &mut command, 101)
        .unwrap()
        .wait(
            Instant::now() + Duration::from_secs(5),
            &Cancel::new().unwrap(),
        )
        .unwrap();
    let mut expired = result("failed");
    expired["truncated"] = true.into();
    expired["exit_code"] = serde_json::Value::Null;
    expired["result_available"] = false.into();
    expired["reason"] = "result_expired".into();
    let snapshot = writer
        .reconcile_local(
            &binding,
            &reply(
                binding.owner().node().as_str(),
                request,
                "result",
                None,
                expired,
            ),
            102,
        )
        .unwrap();
    drop(writer);

    let mut writer = reopen(&path, limit);
    assert!(matches!(
        writer.recover_linux(request, 103).unwrap(),
        LinuxRecovery::Expired { evidence: None, .. }
    ));
    assert_eq!(
        completion.persist(&mut writer, 104).unwrap(),
        ResultObservation::Expired { state: terminal }
    );
    assert_eq!(writer.get(request).unwrap(), Some(snapshot));
    drop(writer);

    let mut writer = reopen(&path, limit);
    let recovery = writer.recover_linux(request, 105).unwrap();
    assert_eq!(
        recovery.receipt(),
        Some(ResultObservation::Expired { state: terminal })
    );
    let LinuxRecovery::Expired {
        evidence: Some(exit),
        ..
    } = recovery
    else {
        panic!("missing native evidence")
    };
    assert_eq!(exit.signal, Some(15));
    assert_eq!(exit.code, None);
    assert_eq!(exit.stop_requested, None);
    assert!(matches!(
        writer.reserve_and_claim(&binding, 106, 206).unwrap(),
        ClaimOutcome::Prior(_)
    ));
}

#[test]
fn slot_keeps_unknown_identity_and_releases_stale_pid_without_signalling() {
    use remote_ledger::DispatchEvidence;
    use remote_runtime::linux::SupervisedChild;
    use serde_json::json;

    for mismatch in ["start_ticks", "namespace_inode"] {
        let scratch = Scratch::new();
        let path = scratch.ledger();
        let limit = 16.try_into().unwrap();
        let binding = fixture_binding(1, ORDINARY);
        let request = id(&binding);
        let mut writer = WriterSession::create_new(&path, limit).unwrap();
        let ClaimOutcome::Claimed(claim) = writer.reserve_and_claim(&binding, 100, 200).unwrap()
        else {
            panic!("missing claim");
        };
        writer
            .record_dispatch(claim, DispatchEvidence::Confirmed, 101)
            .unwrap();
        drop(writer);
        let mut writer = reopen(&path, limit);
        assert!(
            writer.linux_slot_occupied().unwrap(),
            "claim without identity"
        );

        // Simulate an old checkpoint referring to a reused PID or an
        // inaccessible namespace. The actual child must remain untouched.
        let other = SupervisedChild::spawn(request, &mut sleep()).unwrap();
        let mut checkpoint = serde_json::to_value(other.identity()).unwrap();
        checkpoint[mismatch] = json!(u64::MAX);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute(
            "INSERT INTO linux_process_evidence(request_id,event_no,identity_json)
                    SELECT request_id,event_no,?2 FROM request_current WHERE request_id=?1",
            rusqlite::params![request.to_string(), checkpoint.to_string()],
        )
        .unwrap();
        drop(db);
        assert_eq!(
            writer.linux_slot_occupied().unwrap(),
            mismatch == "namespace_inode"
        );
        assert!(matches!(
            writer.recover_linux(request, 201).unwrap(),
            LinuxRecovery::Uncertain
        ));
        assert!(other.identity().reattach(request).unwrap().is_some());
    }
}

#[test]
fn delegated_tree_claim_expiry_precedes_staging_and_release() {
    use remote_runtime::linux::CgroupRoot;
    let Some(directory) = std::env::var_os("GWAY_TEST_CGROUP_ROOT").map(std::path::PathBuf::from)
    else {
        eprintln!("delegated cgroup v2 fixture unavailable");
        return;
    };
    let root = CgroupRoot::open(&directory).unwrap();
    let scratch = Scratch::new();
    let binding = fixture_binding(1, ORDINARY);
    let request = id(&binding);
    let mut writer = WriterSession::create_new(&scratch.ledger(), 16.try_into().unwrap()).unwrap();
    let ClaimOutcome::Claimed(claim) = writer.reserve_and_claim(&binding, 100, 200).unwrap() else {
        panic!("missing claim");
    };
    assert!(matches!(
        writer.launch_linux_tree(
            claim,
            &root,
            &Command::new("/bin/true"),
            (65534, 65534),
            200
        ),
        Err(remote_ledger::LinuxRuntimeError::Ledger(
            LedgerError::InvalidTransition
        ))
    ));
    assert!(!directory.join(format!("gway-{request}")).exists());
    assert!(matches!(
        writer.reserve_and_claim(&binding, 201, 301).unwrap(),
        ClaimOutcome::Prior(_)
    ));
}

#[test]
fn delegated_tree_never_releases_after_preparation_or_failed_commit() {
    use remote_ledger::LinuxRuntimeError;
    use remote_runtime::linux::CgroupRoot;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    let Some(directory) = std::env::var_os("GWAY_TEST_CGROUP_ROOT").map(PathBuf::from) else {
        eprintln!("delegated cgroup v2 fixture unavailable");
        return;
    };
    let root = CgroupRoot::open(&directory).unwrap();
    let scratch = Scratch::new();
    // Permit the unprivileged workload to write only this existing canary.
    fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o711)).unwrap();
    let canary = scratch.0.join("canary");
    fs::write(&canary, "").unwrap();
    fs::set_permissions(&canary, fs::Permissions::from_mode(0o666)).unwrap();
    let path = scratch.ledger();
    let limit = 16.try_into().unwrap();
    let mut writer = WriterSession::create_new(&path, limit).unwrap();
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", r#"printf ran > "$1""#, "canary"])
        .arg(&canary);
    let clock = || -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_micros()
            .try_into()
            .unwrap()
    };
    for (key, fail_commit) in [(11, false), (12, true), (13, false)] {
        let binding = fixture_binding(key, ORDINARY);
        let request = id(&binding);
        let now = clock();
        let expires_at = now + if key == 11 { 1_000_000 } else { 10_000_000 };
        let ClaimOutcome::Claimed(claim) =
            writer.reserve_and_claim(&binding, now, expires_at).unwrap()
        else {
            panic!("missing claim");
        };
        let group = directory.join(format!("gway-{request}"));
        let events = group.join("cgroup.events");
        let db = rusqlite::Connection::open(&path).unwrap();
        let launch = if key == 11 {
            // Hold the SQLite writer lock until the staged helper has
            // reached the cgroup and the reservation has expired.
            db.execute_batch("BEGIN IMMEDIATE").unwrap();
            let root = &root;
            let command = &command;
            let (returned_writer, result) = std::thread::scope(|scope| {
                let launch = scope.spawn(move || {
                    let result =
                        writer.launch_linux_tree(claim, root, command, (65534, 65534), now);
                    (writer, result)
                });
                while !fs::read_to_string(&events)
                    .is_ok_and(|text| text.lines().any(|line| line == "populated 1"))
                {
                    assert!(
                        clock() < expires_at,
                        "helper was not staged before the deadline"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                while clock() < expires_at {
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert_eq!(fs::read_to_string(&canary).unwrap(), "");
                db.execute_batch("ROLLBACK").unwrap();
                launch.join().unwrap()
            });
            writer = returned_writer;
            result
        } else {
            if fail_commit {
                db.execute_batch(
                    "CREATE TRIGGER injected_failure BEFORE INSERT ON linux_process_evidence
                    BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END;",
                )
                .unwrap();
            }
            writer.launch_linux_tree(claim, &root, &command, (65534, 65534), now)
        };
        if key == 13 {
            let exit = launch
                .unwrap()
                .wait(
                    Instant::now() + Duration::from_secs(3),
                    &Cancel::new().unwrap(),
                )
                .unwrap();
            assert!(matches!(
                exit.persist(&mut writer, now + 1).unwrap(),
                ResultObservation::Terminal {
                    exit_code: Some(0),
                    ..
                }
            ));
            assert_eq!(fs::read_to_string(&canary).unwrap(), "ran");
        } else {
            assert!(matches!(
                (launch, fail_commit),
                (Err(LinuxRuntimeError::Ledger(_)), true)
                    | (Err(LinuxRuntimeError::Process), false)
            ));
            if fail_commit {
                db.execute_batch("DROP TRIGGER injected_failure;").unwrap();
            }
            let checkpoint_count: i64 = db
                .query_row(
                    "SELECT count(*) FROM linux_process_evidence WHERE request_id=?1",
                    [request.to_string()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(checkpoint_count, i64::from(!fail_commit));
            assert_eq!(fs::read_to_string(&canary).unwrap(), "");
            drop(writer);
            writer = reopen(&path, limit);
            assert!(matches!(
                writer.recover_linux_tree(&root, request, clock()).unwrap(),
                LinuxRecovery::Uncertain
            ));
            assert!(matches!(
                writer
                    .reserve_and_claim(&binding, now, now + 10_000_000)
                    .unwrap(),
                ClaimOutcome::Prior(_)
            ));
        }
        assert!(
            fs::read_to_string(group.join("cgroup.events"))
                .unwrap()
                .lines()
                .any(|line| line == "populated 0")
        );
        fs::remove_dir(group).unwrap();
    }
}

#[test]
fn older_node_ledger_reopens_without_enabling_output_retention() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let limit = 16.try_into().unwrap();
    let writer = WriterSession::create_new(&path, limit).unwrap();
    let expected = writer.ledger_id();
    drop(writer);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP TRIGGER linux_output_expire; DROP TABLE linux_private_output; PRAGMA user_version=10;").unwrap();
    drop(db);
    let mut writer = reopen(&path, limit);
    assert_eq!(writer.ledger_id(), expected);
    assert!(!writer.supports_linux_output());
    assert_eq!(
        writer.expire_linux_output(0),
        Err(LedgerError::InvalidSchema)
    );
}

#[test]
fn delegated_tree_profile_claim_survives_reopen_and_keeps_pressure_separate() {
    use super::PROFILED;
    use remote_ledger::{LinuxRuntimeError, LinuxTreeSlot};
    use remote_protocol::ProfileBinding;
    use remote_runtime::linux::CgroupRoot;
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    let Some(parent) = std::env::var_os("GWAY_TEST_CGROUP_ROOT").map(std::path::PathBuf::from)
    else {
        eprintln!("delegated cgroup v2 fixture unavailable");
        return;
    };
    fs::write(parent.join("cgroup.subtree_control"), "+memory +pids").unwrap();
    let directory = parent.join("profile-claim");
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("cgroup.subtree_control"), "+memory +pids").unwrap();
    let root = CgroupRoot::open(&directory).unwrap();
    fs::write(directory.join("memory.max"), "268435456").unwrap();
    assert_eq!(
        root.verify_profile_headroom(
            ProfileBinding::from_wire(900, 3, Some(1_073_741_824)).unwrap()
        )
        .unwrap_err()
        .kind(),
        std::io::ErrorKind::WouldBlock
    );
    fs::write(directory.join("pids.max"), "31").unwrap();
    let profile = ProfileBinding::from_wire(300, 2, None).unwrap();
    assert_eq!(
        root.verify_profile_headroom(profile).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    fs::write(directory.join("pids.max"), "max").unwrap();

    let scratch = Scratch::new();
    let path = scratch.ledger();
    let limit = 16.try_into().unwrap();
    let mut writer = WriterSession::create_new(&path, limit).unwrap();
    let now = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_micros()
            .try_into()
            .unwrap()
    };
    let claim = |writer: &mut WriterSession, binder: &_| {
        let instant = now();
        let ClaimOutcome::Claimed(claim) = writer
            .reserve_and_claim(binder, instant, instant + 20_000_000)
            .unwrap()
        else {
            panic!("expected a first claim")
        };
        claim
    };
    fs::write(directory.join("pids.max"), "31").unwrap();
    let denied = fixture_binding(50, PROFILED);
    let denied_claim = claim(&mut writer, &denied);
    assert!(matches!(
        writer.launch_linux_tree_profiled(
            denied_claim,
            &root,
            &Command::new("/bin/true"),
            (65534, 65534),
            now()
        ),
        Err(LinuxRuntimeError::Ledger(LedgerError::Capacity))
    ));
    assert_eq!(
        writer.get(id(&denied)).unwrap().unwrap().state(),
        LedgerState::Rejected(remote_protocol::StartRejection::CapacityOrAdmission)
    );
    assert!(!directory.join(format!("gway-{}", id(&denied))).exists());
    fs::write(directory.join("pids.max"), "max").unwrap();
    let active = fixture_binding(51, PROFILED);
    let checkpoint = claim(&mut writer, &active);
    let execution = writer
        .launch_linux_tree_profiled(checkpoint, &root, &sleep(), (65534, 65534), now())
        .unwrap();
    let identity = serde_json::to_value(execution.identity()).unwrap();
    let comm = format!("/proc/{}/comm", identity["pid"].as_u64().unwrap());
    let started = Instant::now() + Duration::from_secs(3);
    while fs::read_to_string(&comm).unwrap().trim() != "sleep" {
        assert!(Instant::now() < started, "profile sleeper did not start");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(writer);
    let mut writer = reopen(&path, limit);
    assert!(
        matches!(writer.linux_tree_slot(&root).unwrap(), LinuxTreeSlot::Active { id: found, .. } if found == id(&active))
    );
    let second = fixture_binding(52, PROFILED);
    let second_claim = claim(&mut writer, &second);
    assert!(matches!(
        writer.launch_linux_tree_profiled(
            second_claim,
            &root,
            &Command::new("/bin/true"),
            (65534, 65534),
            now()
        ),
        Err(LinuxRuntimeError::Ledger(LedgerError::Capacity))
    ));
    assert!(!directory.join(format!("gway-{}", id(&second))).exists());
    let cancel = Cancel::new().unwrap();
    cancel.request().unwrap();
    execution
        .wait(Instant::now() + Duration::from_secs(3), &cancel)
        .unwrap()
        .persist(&mut writer, now())
        .unwrap();

    // Isolated hosted runner: the test never stresses a real service. The
    // private child caps memory at 128 MiB and task count at 32.
    fs::write(directory.join("memory.swap.max"), "0").unwrap();
    let oom = "allocation = bytearray(160 * 1024 * 1024)\nfor offset in range(0, len(allocation), 4096): allocation[offset] = 1";
    let tasks = r#"
import subprocess
children = []
try:
    for _ in range(32):
        children.append(subprocess.Popen(['/bin/sleep', '10']))
except BlockingIOError:
    pass
else:
    raise AssertionError('task limit was not enforced')
finally:
    for child in children:
        child.terminate()
    for child in children:
        child.wait()
raise SystemExit(7)
"#;
    for (number, script, expected_code) in [(53, oom, None), (54, tasks, Some(7))] {
        let binding = fixture_binding(number, PROFILED);
        let checkpoint = claim(&mut writer, &binding);
        let mut command = Command::new("/usr/bin/python3");
        command.args(["-I", "-c", script]);
        let launched = writer
            .launch_linux_tree_profiled(checkpoint, &root, &command, (65534, 65534), now())
            .unwrap();
        let complete = launched
            .wait(
                Instant::now() + Duration::from_secs(5),
                &Cancel::new().unwrap(),
            )
            .unwrap();
        let pressure = complete.resource_evidence().unwrap();
        assert_eq!(pressure.oom_kills > 0, expected_code.is_none());
        assert_eq!(pressure.task_limit_hits > 0, expected_code.is_some());
        complete.persist_retained(&mut writer, now()).unwrap();
        drop(writer);
        writer = reopen(&path, limit);
        let prior = writer.get(id(&binding)).unwrap().unwrap();
        assert_eq!(prior.state(), LedgerState::Terminal(TerminalState::Failed));
        assert_eq!(prior.legacy_exit_code(), expected_code);
        assert!(matches!(
            writer
                .reserve_and_claim(&binding, now(), now() + 20_000_000)
                .unwrap(),
            ClaimOutcome::Prior(_)
        ));
    }
    for entry in fs::read_dir(&directory).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            fs::remove_dir(entry.path()).unwrap();
        }
    }
    fs::remove_dir(directory).unwrap();
}
