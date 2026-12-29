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
