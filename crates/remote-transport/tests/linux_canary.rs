#![cfg(target_os = "linux")]

use remote_auth::PinnedEndpoint;
use remote_ledger::{LedgerError, LedgerState, WriterSession};
use remote_protocol::{
    CancelObservation, LegacyCursor, LegacyOperation, LegacyRequest, NodeObservation, NodeReply,
    OutputChunk, RequestId, ResultObservation, ShellCommand, StartObservation, StartRejection,
    TerminalState,
};
use remote_runtime::linux::CgroupRoot;
use remote_transport::{
    DurableExecutionError, ExecutionReceiver, LegacyExecutionBackend, LinuxCanaryBackend,
};
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

struct Fixture {
    directory: PathBuf,
    endpoint: PinnedEndpoint,
    id: RequestId,
}

impl Fixture {
    fn new() -> Self {
        let id = RequestId::generate().unwrap();
        let directory = std::env::temp_dir().join(format!("gway-canary-{id}"));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        Self {
            directory,
            endpoint: Self::endpoint(),
            id,
        }
    }

    fn endpoint() -> PinnedEndpoint {
        PinnedEndpoint::new(
            "gway-987654321".parse().unwrap(),
            "10.254.99.7".parse().unwrap(),
            "ab".repeat(32).parse().unwrap(),
        )
        .unwrap()
    }

    fn path(&self) -> PathBuf {
        self.directory.join("ledger")
    }
    fn writer(&self) -> WriterSession {
        WriterSession::create_new(&self.path(), 16.try_into().unwrap()).unwrap()
    }
    fn reopened(&self) -> WriterSession {
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match WriterSession::open_existing(&self.path(), 16.try_into().unwrap()) {
                Ok(writer) => return writer,
                Err(LedgerError::WriterBusy) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(err) => panic!("open failed: {err}"),
            }
        }
    }
    fn frame(&self, op: LegacyOperation) -> LegacyRequest {
        LegacyRequest::new(self.endpoint.node().clone(), self.id, op)
    }
    fn submit(&self) -> LegacyRequest {
        self.frame(LegacyOperation::Submit {
            command: ShellCommand::new("synthetic".into()).unwrap(),
        })
    }
    #[track_caller]
    fn roundtrip(
        &self,
        backend: &mut impl LegacyExecutionBackend<Error = DurableExecutionError>,
        request: &LegacyRequest,
    ) -> NodeObservation {
        let uid = rustix::process::geteuid().as_raw();
        // Root is deliberately excluded from the Linux wire receiver. In a
        // root test container exercise the same codec and backend directly.
        let bytes = if uid != 0 {
            let receiver = ExecutionReceiver::new(self.endpoint.node().clone(), uid).unwrap();
            let mut bytes = Vec::new();
            receiver
                .serve(request.encode().unwrap().as_slice(), &mut bytes, backend)
                .unwrap();
            bytes
        } else {
            let observation = backend.dispatch(request).unwrap_or_else(|error| {
                panic!(
                    "synthetic request {} {:?}: {error:?}",
                    request.request_id(),
                    request.operation()
                )
            });
            NodeReply::encode_for(request, &observation).unwrap()
        };
        NodeReply::decode_for(request, &bytes)
            .unwrap()
            .observation()
            .clone()
    }
    fn result(
        &self,
        backend: &mut impl LegacyExecutionBackend<Error = DurableExecutionError>,
    ) -> NodeObservation {
        let request = self.frame(LegacyOperation::Result {
            cursor: LegacyCursor::new(0).unwrap(),
        });
        self.roundtrip(backend, &request)
    }
    fn wait_terminal(
        &self,
        backend: &mut impl LegacyExecutionBackend<Error = DurableExecutionError>,
        terminal: TerminalState,
        code: Option<i32>,
    ) {
        let limit = Instant::now() + Duration::from_secs(3);
        loop {
            match self.result(backend) {
                NodeObservation::Result(ResultObservation::Terminal {
                    state,
                    exit_code,
                    output,
                    ..
                }) => {
                    assert_eq!(state, terminal);
                    assert_eq!(exit_code, code);
                    assert_eq!(
                        output,
                        OutputChunk::new(String::new(), String::new(), true, None)
                    );
                    break;
                }
                NodeObservation::Result(ResultObservation::Active { .. }) => {
                    assert!(Instant::now() < limit);
                    std::thread::sleep(Duration::from_millis(5));
                }
                other => panic!("unexpected result: {other:?}"),
            }
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

fn prepare_sleep(_: &LegacyRequest) -> Option<(Command, Duration)> {
    let mut command = Command::new("/bin/sleep");
    command.arg("30");
    Some((command, Duration::from_secs(10)))
}

#[test]
fn real_child_cancel_survives_reopen_without_another_start() {
    let fixture = Fixture::new();
    let principal = "000000000000000000000001".parse().unwrap();
    let mut starts = 0;
    {
        let mut backend = LinuxCanaryBackend::new(
            fixture.writer(),
            fixture.endpoint.clone(),
            principal,
            |request: &LegacyRequest| {
                starts += 1;
                prepare_sleep(request)
            },
        );
        for _ in 0..2 {
            assert_eq!(
                fixture.roundtrip(&mut backend, &fixture.submit()),
                NodeObservation::Start(StartObservation::Accepted)
            );
        }
        let cancel = fixture.frame(LegacyOperation::Cancel);
        assert_eq!(
            fixture.roundtrip(&mut backend, &cancel),
            NodeObservation::Cancel(CancelObservation::Requested)
        );
        fixture.wait_terminal(&mut backend, TerminalState::Cancelled, None);
    }
    let mut backend = LinuxCanaryBackend::new(
        fixture.reopened(),
        fixture.endpoint.clone(),
        principal,
        |_: &LegacyRequest| panic!("replay"),
    );
    assert_eq!(
        fixture.roundtrip(&mut backend, &fixture.submit()),
        NodeObservation::Start(StartObservation::Accepted)
    );
    fixture.wait_terminal(&mut backend, TerminalState::Cancelled, None);
    assert_eq!(starts, 1);
}

#[test]
fn deadline_and_normal_exit_commit_without_a_cancel_rpc() {
    for (program, duration, terminal, code) in [
        (
            "/bin/false",
            Duration::from_secs(3),
            TerminalState::Failed,
            Some(1),
        ),
        (
            "/bin/sleep",
            Duration::from_millis(25),
            TerminalState::TimedOut,
            None,
        ),
    ] {
        let fixture = Fixture::new();
        let mut backend = LinuxCanaryBackend::new(
            fixture.writer(),
            fixture.endpoint.clone(),
            "000000000000000000000001".parse().unwrap(),
            move |_: &LegacyRequest| {
                let mut command = Command::new(program);
                if program == "/bin/sleep" {
                    command.arg("30");
                }
                Some((command, duration))
            },
        );
        fixture.roundtrip(&mut backend, &fixture.submit());
        fixture.wait_terminal(&mut backend, terminal, code);
    }
}

#[test]
fn interrupted_supervision_remains_uncertain_after_reopen() {
    let fixture = Fixture::new();
    let principal = "000000000000000000000001".parse().unwrap();
    let mut backend = LinuxCanaryBackend::new(
        fixture.writer(),
        fixture.endpoint.clone(),
        principal,
        prepare_sleep,
    );
    fixture.roundtrip(&mut backend, &fixture.submit());
    drop(backend);
    let writer = fixture.reopened();
    assert_eq!(
        writer.get(fixture.id).unwrap().unwrap().state(),
        LedgerState::Uncertain
    );
    let mut backend = LinuxCanaryBackend::new(
        writer,
        fixture.endpoint.clone(),
        principal,
        |_: &LegacyRequest| panic!("replay"),
    );
    assert_eq!(
        backend.dispatch(&fixture.submit()),
        Err(DurableExecutionError::Uncertain)
    );
}

#[test]
fn expiry_stays_expired_and_profiles_are_refused_before_launch() {
    use remote_protocol::{ExecutionProfile, ProfileBinding, ProfileWireVersion, StartRejection};
    let fixture = Fixture::new();
    let principal = "000000000000000000000001".parse().unwrap();
    {
        let mut backend = LinuxCanaryBackend::new(
            fixture.writer(),
            fixture.endpoint.clone(),
            principal,
            |request: &LegacyRequest| {
                assert_eq!(request.request_id(), fixture.id);
                Some((Command::new("/bin/true"), Duration::from_secs(3)))
            },
        );
        let profiled = LegacyRequest::new(
            fixture.endpoint.node().clone(),
            RequestId::generate().unwrap(),
            LegacyOperation::SubmitProfile {
                command: ShellCommand::new("synthetic".into()).unwrap(),
                binding: ProfileBinding::new(
                    ExecutionProfile::Standard,
                    ProfileWireVersion::RuntimeOnly,
                ),
            },
        );
        assert_eq!(
            fixture.roundtrip(&mut backend, &profiled),
            NodeObservation::Start(StartObservation::Rejected(
                StartRejection::CapacityOrAdmission
            ))
        );
        fixture.roundtrip(&mut backend, &fixture.submit());
        fixture.wait_terminal(&mut backend, TerminalState::Succeeded, Some(0));
    }
    let mut writer = fixture.reopened();
    let prior = writer.get(fixture.id).unwrap().unwrap();
    let result = fixture.frame(LegacyOperation::Result {
        cursor: LegacyCursor::new(0).unwrap(),
    });
    let expired = NodeObservation::Result(ResultObservation::Expired {
        state: TerminalState::Succeeded,
    });
    let frame = NodeReply::encode_for(&result, &expired).unwrap();
    writer
        .reconcile_local(
            prior.binding(),
            &NodeReply::decode_for(&result, &frame).unwrap(),
            prior.updated_at() + 1,
        )
        .unwrap();
    drop(writer);
    let mut backend = LinuxCanaryBackend::new(
        fixture.reopened(),
        fixture.endpoint.clone(),
        principal,
        |_: &LegacyRequest| panic!("replay"),
    );
    assert_eq!(fixture.result(&mut backend), expired);
}

#[test]
fn recovered_live_child_occupies_the_only_slot_until_it_exits() {
    use remote_auth::{RequestKind, RequestOwner};
    use remote_ledger::{ClaimOutcome, RequestBinding};
    use remote_protocol::StartRejection;

    for expired in [false, true] {
        let fixture = Fixture::new();
        let principal = "000000000000000000000001".parse().unwrap();
        let binding = RequestBinding::execution(
            RequestOwner::from_trusted_ledger(
                fixture.id,
                principal,
                fixture.endpoint.node().clone(),
                fixture.endpoint.host_key(),
                RequestKind::OrdinaryExecution,
            ),
            &ShellCommand::new("synthetic".into()).unwrap(),
            None,
        )
        .unwrap();
        let mut writer = fixture.writer();
        let ClaimOutcome::Claimed(claim) = writer.reserve_and_claim(&binding, 100, 200).unwrap()
        else {
            panic!("new claim");
        };
        let mut command = Command::new("/bin/sleep");
        command.arg("30");
        let prior = writer.launch_linux(claim, &mut command, 101).unwrap();
        if expired {
            let result = fixture.frame(LegacyOperation::Result {
                cursor: LegacyCursor::new(0).unwrap(),
            });
            let raw = NodeReply::encode_for(
                &result,
                &NodeObservation::Result(ResultObservation::Expired {
                    state: TerminalState::Succeeded,
                }),
            )
            .unwrap();
            writer
                .reconcile_local(
                    &binding,
                    &NodeReply::decode_for(&result, &raw).unwrap(),
                    102,
                )
                .unwrap();
        }
        drop(writer);

        let submit = || {
            LegacyRequest::new(
                fixture.endpoint.node().clone(),
                RequestId::generate().unwrap(),
                LegacyOperation::Submit {
                    command: ShellCommand::new("synthetic".into()).unwrap(),
                },
            )
        };
        let mut starts = 0;
        {
            let mut backend = LinuxCanaryBackend::new(
                fixture.reopened(),
                fixture.endpoint.clone(),
                principal,
                |_: &LegacyRequest| {
                    starts += 1;
                    Some((Command::new("/bin/true"), Duration::from_secs(3)))
                },
            );
            let blocked = submit();
            for _ in 0..2 {
                assert_eq!(
                    fixture.roundtrip(&mut backend, &blocked),
                    NodeObservation::Start(StartObservation::Rejected(
                        StartRejection::CapacityExhausted
                    ))
                );
            }
            let cancel = backend.dispatch(&fixture.frame(LegacyOperation::Cancel));
            if expired {
                assert_eq!(
                    cancel,
                    Ok(NodeObservation::Cancel(CancelObservation::Terminal(
                        TerminalState::Succeeded
                    )))
                );
                assert_eq!(
                    fixture.result(&mut backend),
                    NodeObservation::Result(ResultObservation::Expired {
                        state: TerminalState::Succeeded
                    })
                );
            } else {
                assert_eq!(cancel, Err(DurableExecutionError::Uncertain));
            }
            assert!(prior.identity().reattach(fixture.id).unwrap().is_some());
            drop(prior);
            assert_eq!(
                fixture.roundtrip(&mut backend, &submit()),
                NodeObservation::Start(StartObservation::Accepted)
            );
        }
        assert_eq!(starts, 1);
    }
}

fn tree_fixture() -> Option<PathBuf> {
    std::env::var_os("GWAY_TEST_CGROUP_ROOT").map(PathBuf::from)
}

fn group_path(root: &std::path::Path, id: RequestId) -> PathBuf {
    root.join(format!("gway-{id}"))
}

fn is_populated(group: &std::path::Path) -> bool {
    fs::read_to_string(group.join("cgroup.events"))
        .unwrap()
        .lines()
        .any(|line| line == "populated 1")
}

fn prepare_tree(duration: Duration) -> impl FnMut(&LegacyRequest) -> Option<(Command, Duration)> {
    move |_| {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "echo private-stdout; echo private-stderr >&2; /bin/sleep 30 & wait",
        ]);
        Some((command, duration))
    }
}

#[test]
fn delegated_tree_receiver_correlates_exit_cancel_timeout_and_expiry() {
    let Some(root) = tree_fixture() else { return };
    let principal = "000000000000000000000001".parse().unwrap();
    for (terminal, expected_code) in [
        (TerminalState::Succeeded, Some(0)),
        (TerminalState::Cancelled, None),
        (TerminalState::TimedOut, None),
    ] {
        let fixture = Fixture::new();
        let mut starts = 0;
        let cancel = fixture.frame(LegacyOperation::Cancel);
        let group = group_path(&root, fixture.id);
        {
            let mut backend = LinuxCanaryBackend::new_contained(
                fixture.writer(),
                fixture.endpoint.clone(),
                principal,
                CgroupRoot::open(&root).unwrap(),
                (65534, 65534),
                |_: &LegacyRequest| {
                    starts += 1;
                    let mut command = Command::new("/bin/sh");
                    let (script, duration) = match terminal {
                        TerminalState::Succeeded => {
                            ("echo private; echo private >&2", Duration::from_secs(5))
                        }
                        TerminalState::TimedOut => (
                            "(while :; do /bin/sleep .02; done) & wait",
                            Duration::from_millis(500),
                        ),
                        _ => (
                            "(while :; do /bin/sleep .02; done) & wait",
                            Duration::from_secs(5),
                        ),
                    };
                    command.args(["-c", script]);
                    Some((command, duration))
                },
            )
            .unwrap();
            for _ in 0..2 {
                assert_eq!(
                    fixture.roundtrip(&mut backend, &fixture.submit()),
                    NodeObservation::Start(StartObservation::Accepted)
                );
            }
            if terminal == TerminalState::Cancelled {
                // Let the fixed launch guard acknowledge the payload. Any
                // active observation alone is insufficient to prove exec.
                let proc_file = group.join("cgroup.procs");
                let limit = Instant::now() + Duration::from_secs(3);
                while fs::read_to_string(&proc_file).unwrap().lines().count() < 2 {
                    assert!(Instant::now() < limit);
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert_eq!(
                    fixture.roundtrip(&mut backend, &cancel),
                    NodeObservation::Cancel(CancelObservation::Requested)
                );
            }
            fixture.wait_terminal(&mut backend, terminal, expected_code);
            assert!(!is_populated(&group));
            assert_eq!(
                fixture.roundtrip(&mut backend, &cancel),
                NodeObservation::Cancel(CancelObservation::Terminal(terminal))
            );
        }
        assert_eq!(starts, 1);
        let mut writer = fixture.reopened();
        let prior = writer.get(fixture.id).unwrap().unwrap();
        assert_eq!(
            prior.cancel_requested(),
            terminal == TerminalState::Cancelled
        );
        let result = fixture.frame(LegacyOperation::Result {
            cursor: LegacyCursor::new(0).unwrap(),
        });
        let expired = NodeObservation::Result(ResultObservation::Expired { state: terminal });
        let raw = NodeReply::encode_for(&result, &expired).unwrap();
        writer
            .reconcile_local(
                prior.binding(),
                &NodeReply::decode_for(&result, &raw).unwrap(),
                prior.updated_at() + 1,
            )
            .unwrap();
        let mut backend = LinuxCanaryBackend::new_contained(
            writer,
            fixture.endpoint.clone(),
            principal,
            CgroupRoot::open(&root).unwrap(),
            (65534, 65534),
            |_: &LegacyRequest| panic!("replay"),
        )
        .unwrap();
        assert_eq!(fixture.result(&mut backend), expired);
        assert_eq!(
            fixture.roundtrip(&mut backend, &fixture.submit()),
            NodeObservation::Start(StartObservation::Accepted)
        );
        fs::remove_dir(group).unwrap();
    }
}

#[test]
fn delegated_tree_receiver_recovers_after_abrupt_exit() {
    use std::process::Stdio;
    let Some(root) = tree_fixture() else { return };
    let principal = "000000000000000000000001".parse().unwrap();
    if let Some(directory) = std::env::var_os("GWAY_TEST_CRASH_DIR") {
        let fixture = Fixture {
            directory: directory.into(),
            id: std::env::var("GWAY_TEST_CRASH_ID")
                .unwrap()
                .parse()
                .unwrap(),
            endpoint: Fixture::endpoint(),
        };
        let duration = Duration::from_secs(
            std::env::var("GWAY_TEST_CRASH_SECONDS")
                .unwrap()
                .parse()
                .unwrap(),
        );
        let mut backend = LinuxCanaryBackend::new_contained(
            fixture.writer(),
            fixture.endpoint.clone(),
            principal,
            CgroupRoot::open(&root).unwrap(),
            (65534, 65534),
            prepare_tree(duration),
        )
        .unwrap();
        assert_eq!(
            fixture.roundtrip(&mut backend, &fixture.submit()),
            NodeObservation::Start(StartObservation::Accepted)
        );
        let procs = group_path(&root, fixture.id).join("cgroup.procs");
        let limit = Instant::now() + Duration::from_secs(1);
        while fs::read_to_string(&procs).unwrap().lines().count() < 2 {
            assert!(
                Instant::now() < limit,
                "payload did not create its descendant"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // Process exit bypasses the backend destructor and the parent-owned
        // wait handle. The dedicated kernel group stays behind.
        std::process::exit(0);
    }

    for cancel in [true, false] {
        let fixture = Fixture::new();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "delegated_tree_receiver_recovers_after_abrupt_exit",
            ])
            .env("GWAY_TEST_CRASH_DIR", &fixture.directory)
            .env("GWAY_TEST_CRASH_ID", fixture.id.to_string())
            .env("GWAY_TEST_CRASH_SECONDS", if cancel { "10" } else { "2" })
            .stdin(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let group = group_path(&root, fixture.id);
        assert!(is_populated(&group));
        let mut backend = LinuxCanaryBackend::new_contained(
            fixture.reopened(),
            fixture.endpoint.clone(),
            principal,
            CgroupRoot::open(&root).unwrap(),
            (65534, 65534),
            |request: &LegacyRequest| {
                assert_ne!(
                    request.request_id(),
                    fixture.id,
                    "original claim was replayed"
                );
                Some((Command::new("/bin/true"), Duration::from_secs(5)))
            },
        )
        .unwrap();
        let fresh_submit = || {
            LegacyRequest::new(
                fixture.endpoint.node().clone(),
                RequestId::generate().unwrap(),
                fixture.submit().operation().clone(),
            )
        };
        if cancel {
            assert_eq!(
                fixture.roundtrip(&mut backend, &fixture.submit()),
                NodeObservation::Start(StartObservation::Accepted)
            );
            assert!(matches!(
                fixture.result(&mut backend),
                NodeObservation::Result(ResultObservation::Active { .. })
            ));
            assert_eq!(
                fixture.roundtrip(&mut backend, &fresh_submit()),
                NodeObservation::Start(StartObservation::Rejected(
                    StartRejection::CapacityExhausted
                ))
            );
            assert_eq!(
                fixture.roundtrip(&mut backend, &fixture.frame(LegacyOperation::Cancel)),
                NodeObservation::Cancel(CancelObservation::Requested)
            );
        }
        // Timeout must drain the recovered group without a result RPC.
        let limit = Instant::now() + Duration::from_secs(5);
        while is_populated(&group) {
            assert!(Instant::now() < limit);
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(backend);
        let writer = fixture.reopened();
        let row = writer.get(fixture.id).unwrap().unwrap();
        let state = if cancel {
            LedgerState::Dispatched
        } else {
            LedgerState::Uncertain
        };
        assert_eq!(row.state(), state);
        assert_eq!(row.cancel_requested(), cancel);
        let mut backend = LinuxCanaryBackend::new_contained(
            writer,
            fixture.endpoint.clone(),
            principal,
            CgroupRoot::open(&root).unwrap(),
            (65534, 65534),
            |request: &LegacyRequest| {
                assert_ne!(request.request_id(), fixture.id);
                Some((Command::new("/bin/true"), Duration::from_secs(5)))
            },
        )
        .unwrap();
        assert_eq!(
            backend.dispatch(&fixture.submit()),
            Err(DurableExecutionError::Uncertain)
        );
        let result = fixture.frame(LegacyOperation::Result {
            cursor: LegacyCursor::new(0).unwrap(),
        });
        assert_eq!(
            backend.dispatch(&result),
            Err(DurableExecutionError::Uncertain)
        );
        let fresh = fresh_submit();
        assert_eq!(
            fixture.roundtrip(&mut backend, &fresh),
            NodeObservation::Start(StartObservation::Accepted)
        );
        let fresh_group = group_path(&root, fresh.request_id());
        drop(backend);
        assert!(!is_populated(&fresh_group));
        fs::remove_dir(fresh_group).unwrap();
        fs::remove_dir(group).unwrap();
    }
}

#[test]
fn delegated_tree_receiver_retains_bounded_private_pages_until_expiry() {
    let Some(root) = tree_fixture() else { return };
    let fixture = Fixture::new();
    let principal = "000000000000000000000001".parse().unwrap();
    let prepare = |_: &LegacyRequest| {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            r#"
            /usr/bin/head -c 4095 /dev/zero | /usr/bin/tr '\000' a
            printf 'é'
            /usr/bin/head -c 30000 /dev/zero | /usr/bin/tr '\000' b
            printf 'private-stderr\377' >&2
            /usr/bin/head -c 30000 /dev/zero | /usr/bin/tr '\000' c >&2
        "#,
        ]);
        Some((command, Duration::from_secs(6)))
    };
    let mut backend = LinuxCanaryBackend::new_contained_retaining_output(
        fixture.writer(),
        fixture.endpoint.clone(),
        principal,
        CgroupRoot::open(&root).unwrap(),
        (65534, 65534),
        prepare,
    )
    .unwrap();
    assert_eq!(
        fixture.roundtrip(&mut backend, &fixture.submit()),
        NodeObservation::Start(StartObservation::Accepted)
    );
    let deadline = Instant::now() + Duration::from_secs(4);
    let first = loop {
        match fixture.result(&mut backend) {
            NodeObservation::Result(ResultObservation::Terminal {
                state: TerminalState::Succeeded,
                output,
                ..
            }) => break output,
            NodeObservation::Result(ResultObservation::Active { output, .. }) => {
                assert!(output.stdout().is_empty() && output.stderr().is_empty());
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            other => panic!("unexpected result: {other:?}"),
        }
    };
    assert_eq!(first.stdout(), "a".repeat(4095));
    assert_eq!(first.next_cursor().unwrap().get(), 4095);
    assert!(first.truncated());
    drop(backend);

    let reopen = |writer, principal| {
        LinuxCanaryBackend::new_contained_retaining_output(
            writer,
            fixture.endpoint.clone(),
            principal,
            CgroupRoot::open(&root).unwrap(),
            (65534, 65534),
            |_: &LegacyRequest| panic!("original claim replayed"),
        )
        .unwrap()
    };
    let mut wrong = reopen(
        fixture.reopened(),
        "000000000000000000000002".parse().unwrap(),
    );
    let result = |cursor| fixture.frame(LegacyOperation::Result { cursor });
    assert_eq!(
        wrong.dispatch(&result(LegacyCursor::new(0).unwrap())),
        Err(DurableExecutionError::Ledger(LedgerError::BindingMismatch))
    );
    drop(wrong);
    let mut backend = reopen(fixture.reopened(), principal);
    let mut cursor = LegacyCursor::new(0).unwrap();
    let mut stdout = String::new();
    let mut stderr = String::new();
    loop {
        let NodeObservation::Result(ResultObservation::Terminal {
            state: TerminalState::Succeeded,
            output,
            exit_code: Some(0),
            ..
        }) = fixture.roundtrip(&mut backend, &result(cursor))
        else {
            panic!("retained terminal page");
        };
        if cursor.get() == 0 {
            assert_eq!(output, first);
        }
        stdout.push_str(output.stdout());
        stderr.push_str(output.stderr());
        assert!(output.truncated());
        let Some(next) = output.next_cursor() else {
            break;
        };
        assert!(next.get() > cursor.get());
        cursor = next;
    }
    let cap = remote_runtime::linux::STREAM_LIMIT;
    assert_eq!(
        stdout,
        format!("{}é{}", "a".repeat(4095), "b".repeat(cap - 4097))
    );
    assert_eq!(stderr, format!("private-stderr�{}", "c".repeat(cap - 15)));
    drop(backend);

    let mut writer = fixture.reopened();
    let prior = writer.get(fixture.id).unwrap().unwrap();
    let expires = prior.updated_at() + 300_000_000;
    assert!(matches!(
        writer
            .retained_linux_result(prior.binding(), LegacyCursor::new(0).unwrap(), expires - 1)
            .unwrap(),
        Some(ResultObservation::Terminal { .. })
    ));
    writer.expire_linux_output(expires).unwrap();
    drop(writer);
    let mut backend = reopen(fixture.reopened(), principal);
    assert_eq!(
        fixture.result(&mut backend),
        NodeObservation::Result(ResultObservation::Expired {
            state: TerminalState::Succeeded
        })
    );
    assert_eq!(
        fixture.roundtrip(&mut backend, &fixture.submit()),
        NodeObservation::Start(StartObservation::Accepted)
    );
    drop(backend);
    fs::remove_dir(group_path(&root, fixture.id)).unwrap();
}

#[test]
fn delegated_tree_output_pressure_keeps_terminal_exit_evidence() {
    use remote_ledger::WriterByteBudget;
    use std::num::NonZeroU64;

    let Some(root) = tree_fixture() else { return };
    let fixture = Fixture::new();
    drop(fixture.writer());
    let file_bytes = fs::metadata(fixture.path()).unwrap().len();
    let budget = WriterByteBudget {
        admission_bytes: file_bytes + 48 * 1024,
        database_bytes: file_bytes + 256 * 1024,
        spare_bytes: NonZeroU64::new(1024).unwrap(),
    };
    let writer =
        WriterSession::open_bounded(&fixture.path(), 16.try_into().unwrap(), budget).unwrap();
    let mut backend = LinuxCanaryBackend::new_contained_retaining_output(
        writer,
        fixture.endpoint.clone(),
        "000000000000000000000001".parse().unwrap(),
        CgroupRoot::open(&root).unwrap(),
        (65534, 65534),
        |_: &LegacyRequest| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "printf private-pressure; exit 17"]);
            Some((command, Duration::from_secs(4)))
        },
    )
    .unwrap();
    assert_eq!(
        fixture.roundtrip(&mut backend, &fixture.submit()),
        NodeObservation::Start(StartObservation::Accepted)
    );
    let limit = Instant::now() + Duration::from_secs(3);
    loop {
        match fixture.result(&mut backend) {
            NodeObservation::Result(ResultObservation::Active { .. }) => {
                assert!(Instant::now() < limit);
                std::thread::sleep(Duration::from_millis(5));
            }
            NodeObservation::Result(ResultObservation::Expired {
                state: TerminalState::Failed,
            }) => break,
            reply => panic!("unexpected receipt: {reply:?}"),
        }
    }
    drop(backend);
    let writer =
        WriterSession::open_bounded(&fixture.path(), 16.try_into().unwrap(), budget).unwrap();
    let row = writer.get(fixture.id).unwrap().unwrap();
    assert_eq!(row.state(), LedgerState::Terminal(TerminalState::Failed));
    assert_eq!(row.legacy_exit_code(), Some(17));
    fs::remove_dir(group_path(&root, fixture.id)).unwrap();
}

#[test]
fn delegated_tree_disabling_capture_still_reaps_old_output_on_reopen() {
    use remote_auth::{RequestKind, RequestOwner};
    use remote_ledger::{ClaimOutcome, RequestBinding};
    use remote_runtime::linux::Cancel;
    use std::time::{SystemTime, UNIX_EPOCH};

    let Some(root) = tree_fixture() else { return };
    let fixture = Fixture::new();
    let portal = CgroupRoot::open(&root).unwrap();
    let principal = "000000000000000000000001".parse().unwrap();
    let mut writer = fixture.writer();
    let binding = RequestBinding::execution(
        RequestOwner::from_trusted_ledger(
            fixture.id,
            principal,
            fixture.endpoint.node().clone(),
            fixture.endpoint.host_key(),
            RequestKind::OrdinaryExecution,
        ),
        &ShellCommand::new("synthetic".into()).unwrap(),
        None,
    )
    .unwrap();
    let now = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_micros(),
    )
    .unwrap();
    let past = now - 301_000_000;
    let ClaimOutcome::Claimed(claim) = writer
        .reserve_and_claim(&binding, past, now + 10_000_000)
        .unwrap()
    else {
        panic!("fresh synthetic claim");
    };
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "printf prior-capture; exit 17"]);
    writer
        .launch_linux_tree_retained(claim, &portal, &command, (65534, 65534), past)
        .unwrap()
        .wait(
            Instant::now() + Duration::from_secs(3),
            &Cancel::new().unwrap(),
        )
        .unwrap()
        .persist_retained(&mut writer, past)
        .unwrap();
    assert!(matches!(
        writer.retained_linux_result(&binding, LegacyCursor::new(0).unwrap(), past).unwrap(),
        Some(ResultObservation::Terminal { output, .. }) if output.stdout() == "prior-capture"
    ));
    drop(writer);

    let mut backend = LinuxCanaryBackend::new_contained(
        fixture.reopened(),
        fixture.endpoint.clone(),
        principal,
        portal,
        (65534, 65534),
        |_: &LegacyRequest| panic!("must not replay"),
    )
    .unwrap();
    assert_eq!(
        fixture.result(&mut backend),
        NodeObservation::Result(ResultObservation::Expired {
            state: TerminalState::Failed
        })
    );
    drop(backend);
    let mut writer = fixture.reopened();
    let receipt = writer.get(fixture.id).unwrap().unwrap();
    assert_eq!(receipt.legacy_exit_code(), Some(17));
    assert_eq!(
        writer
            .retained_linux_result(&binding, LegacyCursor::new(0).unwrap(), past)
            .unwrap(),
        Some(ResultObservation::Expired {
            state: TerminalState::Failed
        })
    );
    assert!(
        !fs::read(fixture.path())
            .unwrap()
            .windows(b"prior-capture".len())
            .any(|w| w == b"prior-capture")
    );
    fs::remove_dir(group_path(&root, fixture.id)).unwrap();
}

#[test]
fn delegated_tree_profile_receiver_persists_timeout_for_both_wire_versions() {
    use remote_ledger::WriterByteBudget;
    use remote_protocol::ProfileBinding;
    use std::num::NonZeroU64;

    let Some(root) = tree_fixture() else { return };
    let refused = Fixture::new();
    let writer = WriterSession::create_bounded_profiled(
        &refused.path(),
        16.try_into().unwrap(),
        WriterByteBudget {
            admission_bytes: 8 * 1024 * 1024,
            database_bytes: 16 * 1024 * 1024,
            spare_bytes: NonZeroU64::new(16 * 1024 * 1024).unwrap(),
        },
    )
    .unwrap();
    let mut canary = LinuxCanaryBackend::new_contained_profiled(
        writer,
        refused.endpoint.clone(),
        "000000000000000000000001".parse().unwrap(),
        CgroupRoot::open(&root).unwrap(),
        (65534, 65534),
        |_: &LegacyRequest| panic!("a refused profile must not prepare the command"),
        remote_transport::LinuxProfilePolicy::CanaryV2Standard,
    )
    .unwrap();
    let request = refused.frame(LegacyOperation::SubmitProfile {
        command: ShellCommand::new("exit 91".into()).unwrap(),
        binding: ProfileBinding::from_wire(900, 2, None).unwrap(),
    });
    for _ in 0..2 {
        assert_eq!(
            refused.roundtrip(&mut canary, &request),
            NodeObservation::Start(StartObservation::Rejected(
                StartRejection::CapacityOrAdmission
            ))
        );
    }
    drop(canary);
    for profile in [
        ProfileBinding::from_wire(300, 2, None).unwrap(),
        ProfileBinding::from_wire(300, 3, Some(536_870_912)).unwrap(),
    ] {
        let fixture = Fixture::new();
        let writer = WriterSession::create_bounded_profiled(
            &fixture.path(),
            16.try_into().unwrap(),
            WriterByteBudget {
                admission_bytes: 8 * 1024 * 1024,
                database_bytes: 16 * 1024 * 1024,
                spare_bytes: NonZeroU64::new(16 * 1024 * 1024).unwrap(),
            },
        )
        .unwrap();
        let mut backend = LinuxCanaryBackend::new_contained_profiled(
            writer,
            fixture.endpoint.clone(),
            "000000000000000000000001".parse().unwrap(),
            CgroupRoot::open(&root).unwrap(),
            (65534, 65534),
            |_: &LegacyRequest| Some((Command::new("/bin/false"), Duration::from_millis(750))),
            remote_transport::LinuxProfilePolicy::LaboratoryV2V3,
        )
        .unwrap();
        let submit = fixture.frame(LegacyOperation::SubmitProfile {
            command: ShellCommand::new("printf deadline-out; exec /bin/sleep 20".into()).unwrap(),
            binding: profile,
        });
        assert_eq!(
            fixture.roundtrip(&mut backend, &submit),
            NodeObservation::Start(StartObservation::Accepted)
        );
        let poll = fixture.frame(LegacyOperation::ResultProfile {
            binding: profile,
            cursor: LegacyCursor::new(0).unwrap(),
        });
        let limit = Instant::now() + Duration::from_secs(5);
        loop {
            match fixture.roundtrip(&mut backend, &poll) {
                NodeObservation::Result(ResultObservation::Terminal {
                    state: TerminalState::TimedOut,
                    output,
                    ..
                }) => {
                    assert_eq!(output.stdout(), "deadline-out");
                    break;
                }
                NodeObservation::Result(ResultObservation::Active { .. }) => {
                    assert!(Instant::now() < limit);
                    std::thread::sleep(Duration::from_millis(10));
                }
                other => panic!("unexpected receipt: {other:?}"),
            }
        }
        drop(backend);
        assert_eq!(
            fixture.reopened().get(fixture.id).unwrap().unwrap().state(),
            LedgerState::Terminal(TerminalState::TimedOut)
        );
        fs::remove_dir(group_path(&root, fixture.id)).unwrap();
    }
}
