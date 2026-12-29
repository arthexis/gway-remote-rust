#![cfg(target_os = "linux")]

use remote_auth::PinnedEndpoint;
use remote_ledger::{LedgerError, LedgerState, WriterSession};
use remote_protocol::{
    CancelObservation, LegacyOperation, LegacyRequest, NodeObservation, OutputChunk, RequestId,
    ResultObservation, ShellCommand, StartObservation, TerminalState,
};
use remote_transport::{DurableExecutionBackend, DurableExecutionError, LegacyExecutionBackend};
use std::{fs, os::unix::fs::DirBuilderExt, panic::AssertUnwindSafe};

struct Runtime {
    starts: usize,
    crash: bool,
}

impl LegacyExecutionBackend for Runtime {
    type Error = ();

    fn dispatch(&mut self, request: &LegacyRequest) -> Result<NodeObservation, Self::Error> {
        Ok(match request.operation() {
            LegacyOperation::Submit { .. } => {
                self.starts += 1;
                assert!(!self.crash, "synthetic crash after launch");
                NodeObservation::Start(StartObservation::Accepted)
            }
            LegacyOperation::Cancel => NodeObservation::Cancel(CancelObservation::Requested),
            LegacyOperation::Result { .. } => {
                NodeObservation::Result(ResultObservation::Terminal {
                    state: TerminalState::Cancelled,
                    output: OutputChunk::new(String::new(), String::new(), false, None),
                    exit_code: Some(-15),
                    started_at: None,
                    finished_at: None,
                })
            }
            _ => return Err(()),
        })
    }
}

#[test]
fn interrupted_start_is_never_replayed_and_can_be_reconciled_after_reopen() {
    let root = std::env::temp_dir().join(format!("receiver-{}", RequestId::generate().unwrap()));
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let path = root.join("ledger");
    let endpoint = PinnedEndpoint::new(
        "gway-987654321".parse().unwrap(),
        "10.254.99.7".parse().unwrap(),
        "ab".repeat(32).parse().unwrap(),
    )
    .unwrap();
    let principal = "000000000000000000000001".parse().unwrap();
    let id = RequestId::generate().unwrap();
    let request = |op| LegacyRequest::new(endpoint.node().clone(), id, op);
    let submit = |text: &str| {
        request(LegacyOperation::Submit {
            command: ShellCommand::new(text.into()).unwrap(),
        })
    };
    let limit = 16.try_into().unwrap();
    let mut writer = WriterSession::create_new(&path, limit).unwrap();
    let mut runtime = Runtime {
        starts: 0,
        crash: true,
    };
    let unwind = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let mut backend =
            DurableExecutionBackend::new(&mut writer, &mut runtime, &endpoint, principal, 100, 200);
        let _ = backend.dispatch(&submit("synthetic"));
    }));
    assert!(unwind.is_err());
    assert_eq!(runtime.starts, 1);
    drop(writer);
    let mut writer = WriterSession::open_existing(&path, limit).unwrap();
    assert_eq!(
        writer.get(id).unwrap().unwrap().state(),
        LedgerState::Dispatching
    );
    {
        let mut backend =
            DurableExecutionBackend::new(&mut writer, &mut runtime, &endpoint, principal, 101, 201);
        assert_eq!(
            backend.dispatch(&submit("synthetic")),
            Err(DurableExecutionError::Uncertain)
        );
        assert_eq!(
            backend.dispatch(&submit("changed")),
            Err(DurableExecutionError::Ledger(LedgerError::BindingMismatch))
        );
        assert_eq!(
            backend.dispatch(&request(LegacyOperation::Cancel)),
            Ok(NodeObservation::Cancel(CancelObservation::Requested))
        );
    }
    let active = writer.get(id).unwrap().unwrap();
    assert_eq!(active.state(), LedgerState::Dispatched);
    assert!(active.cancel_requested());
    {
        let mut backend =
            DurableExecutionBackend::new(&mut writer, &mut runtime, &endpoint, principal, 102, 202);
        assert!(matches!(
            backend.dispatch(&request(LegacyOperation::Result {
                cursor: remote_protocol::LegacyCursor::new(0).unwrap()
            })),
            Ok(NodeObservation::Result(ResultObservation::Terminal {
                state: TerminalState::Cancelled,
                ..
            }))
        ));
        assert_eq!(
            backend.dispatch(&submit("synthetic")),
            Ok(NodeObservation::Start(StartObservation::Accepted))
        );
    }
    let terminal = writer.get(id).unwrap().unwrap();
    assert_eq!(
        terminal.state(),
        LedgerState::Terminal(TerminalState::Cancelled)
    );
    assert_eq!(terminal.legacy_exit_code(), Some(-15));
    assert_eq!(runtime.starts, 1);
    drop(writer);
    fs::remove_dir_all(root).unwrap();
}

struct Store(std::path::PathBuf);

impl Store {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "receiver-review-{}",
            RequestId::generate().unwrap()
        ));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        Self(root)
    }

    fn path(&self) -> std::path::PathBuf {
        self.0.join("ledger")
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn endpoint(key: &str) -> PinnedEndpoint {
    PinnedEndpoint::new(
        "gway-987654321".parse().unwrap(),
        "10.254.99.7".parse().unwrap(),
        key.repeat(32).parse().unwrap(),
    )
    .unwrap()
}

fn request_id() -> RequestId {
    "00000000000000000000000000000001".parse().unwrap()
}

fn submit(ep: &PinnedEndpoint) -> LegacyRequest {
    LegacyRequest::new(
        ep.node().clone(),
        request_id(),
        LegacyOperation::Submit {
            command: ShellCommand::new("synthetic-private-command".into()).unwrap(),
        },
    )
}

#[test]
fn writer_lease_blocks_concurrent_receiver_until_prior_evidence_exists() {
    use std::sync::{Arc, Barrier};
    let store = Store::new();
    let path = store.path();
    let limit = 16.try_into().unwrap();
    let mut writer = WriterSession::create_new(&path, limit).unwrap();
    let gate = Arc::new(Barrier::new(2));
    let ep = endpoint("ab");
    let peer = "000000000000000000000001".parse().unwrap();
    let mut starts = 0;
    struct Pausing<'a>(&'a Barrier, &'a mut usize);
    impl LegacyExecutionBackend for Pausing<'_> {
        type Error = ();
        fn dispatch(&mut self, _: &LegacyRequest) -> Result<NodeObservation, ()> {
            *self.1 += 1;
            self.0.wait();
            self.0.wait();
            Ok(NodeObservation::Start(StartObservation::Accepted))
        }
    }
    std::thread::scope(|threads| {
        threads.spawn(|| {
            gate.wait();
            let blocked = WriterSession::open_existing(&path, limit).is_err();
            gate.wait();
            assert!(blocked);
        });
        let mut runtime = Pausing(&gate, &mut starts);
        let mut backend =
            DurableExecutionBackend::new(&mut writer, &mut runtime, &ep, peer, 100, 200);
        assert_eq!(
            backend.dispatch(&submit(&ep)),
            Ok(NodeObservation::Start(StartObservation::Accepted))
        );
    });
    drop(writer);
    let mut writer = WriterSession::open_existing(&path, limit).unwrap();
    let mut runtime = Runtime {
        starts: 0,
        crash: true,
    };
    let mut backend = DurableExecutionBackend::new(&mut writer, &mut runtime, &ep, peer, 101, 201);
    assert_eq!(
        backend.dispatch(&submit(&ep)),
        Ok(NodeObservation::Start(StartObservation::Accepted))
    );
    assert_eq!(starts, 1);
    assert_eq!(runtime.starts, 0);
}

#[test]
fn followups_reject_changed_pin_principal_and_profile_before_runtime() {
    use remote_protocol::{ExecutionProfile, ProfileBinding, ProfileWireVersion};
    struct Never;
    impl LegacyExecutionBackend for Never {
        type Error = ();
        fn dispatch(&mut self, _: &LegacyRequest) -> Result<NodeObservation, ()> {
            panic!("unmatched followup reached runtime")
        }
    }
    let store = Store::new();
    let mut writer = WriterSession::create_new(&store.path(), 16.try_into().unwrap()).unwrap();
    let ep = endpoint("ab");
    let changed = endpoint("bc");
    let peer = "000000000000000000000001".parse().unwrap();
    let other = "000000000000000000000002".parse().unwrap();
    let mut runtime = Runtime {
        starts: 0,
        crash: false,
    };
    DurableExecutionBackend::new(&mut writer, &mut runtime, &ep, peer, 100, 200)
        .dispatch(&submit(&ep))
        .unwrap();
    let prior = writer.get(request_id()).unwrap();
    for (pin, principal, op) in [
        (&changed, peer, LegacyOperation::Cancel),
        (&ep, other, LegacyOperation::Cancel),
        (
            &ep,
            peer,
            LegacyOperation::CancelProfile {
                binding: ProfileBinding::new(
                    ExecutionProfile::Standard,
                    ProfileWireVersion::RuntimeOnly,
                ),
            },
        ),
    ] {
        let mut never = Never;
        let mut backend =
            DurableExecutionBackend::new(&mut writer, &mut never, pin, principal, 101, 201);
        let request = LegacyRequest::new(ep.node().clone(), request_id(), op);
        assert_eq!(
            backend.dispatch(&request),
            Err(DurableExecutionError::Ledger(LedgerError::BindingMismatch))
        );
    }
    assert_eq!(prior, writer.get(request_id()).unwrap());
    assert!(!format!("{prior:?}").contains("synthetic-private-command"));
}

#[test]
fn ambiguous_runtime_observations_consume_the_claim_without_leaking_details() {
    struct Unclear(bool);
    impl LegacyExecutionBackend for Unclear {
        type Error = &'static str;
        fn dispatch(&mut self, _: &LegacyRequest) -> Result<NodeObservation, Self::Error> {
            if self.0 {
                Ok(NodeObservation::Cancel(CancelObservation::Requested))
            } else {
                Err("private synthetic launch detail")
            }
        }
    }
    for incompatible in [false, true] {
        let store = Store::new();
        let limit = 16.try_into().unwrap();
        let mut writer = WriterSession::create_new(&store.path(), limit).unwrap();
        let ep = endpoint("ab");
        let peer = "000000000000000000000001".parse().unwrap();
        let mut runtime = Unclear(incompatible);
        let mut backend =
            DurableExecutionBackend::new(&mut writer, &mut runtime, &ep, peer, 100, 200);
        assert_eq!(
            backend.dispatch(&submit(&ep)),
            Err(DurableExecutionError::Uncertain)
        );
        drop(writer);
        let mut writer = WriterSession::open_existing(&store.path(), limit).unwrap();
        assert_eq!(
            writer.get(request_id()).unwrap().unwrap().state(),
            LedgerState::Uncertain
        );
        let mut runtime = Runtime {
            starts: 0,
            crash: true,
        };
        let mut backend =
            DurableExecutionBackend::new(&mut writer, &mut runtime, &ep, peer, 101, 201);
        assert_eq!(
            backend.dispatch(&submit(&ep)),
            Err(DurableExecutionError::Uncertain)
        );
        assert_eq!(runtime.starts, 0);
    }
}

#[test]
fn expired_result_never_releases_late_output_after_reopen() {
    use remote_ledger::WorkerEvidence;
    use remote_protocol::{
        ExecutionProfile, LegacyCursor, NodeReply, ProfileBinding, ProfileWireVersion,
    };

    struct ExpiringRuntime {
        starts: usize,
        result: ResultObservation,
    }
    impl LegacyExecutionBackend for ExpiringRuntime {
        type Error = ();

        fn dispatch(&mut self, request: &LegacyRequest) -> Result<NodeObservation, ()> {
            match request.operation() {
                LegacyOperation::Submit { .. } | LegacyOperation::SubmitProfile { .. } => {
                    self.starts += 1;
                    Ok(NodeObservation::Start(StartObservation::Accepted))
                }
                LegacyOperation::Result { .. } | LegacyOperation::ResultProfile { .. } => {
                    Ok(NodeObservation::Result(self.result.clone()))
                }
                _ => Err(()),
            }
        }
    }

    let v2 = ProfileBinding::new(ExecutionProfile::Standard, ProfileWireVersion::RuntimeOnly);
    let v3 = ProfileBinding::new(
        ExecutionProfile::Extended,
        ProfileWireVersion::RuntimeAndMemory,
    );
    for profile in [None, Some(v2), Some(v3)] {
        let store = Store::new();
        let limit = 16.try_into().unwrap();
        let ep = endpoint("ab");
        let principal = "000000000000000000000001".parse().unwrap();
        let cursor = LegacyCursor::new(0).unwrap();
        let result = LegacyRequest::new(
            ep.node().clone(),
            request_id(),
            match profile {
                Some(binding) => LegacyOperation::ResultProfile { cursor, binding },
                None => LegacyOperation::Result { cursor },
            },
        );
        let initial = match profile {
            Some(binding) => LegacyRequest::new(
                ep.node().clone(),
                request_id(),
                LegacyOperation::SubmitProfile {
                    command: ShellCommand::new("synthetic-private-command".into()).unwrap(),
                    binding,
                },
            ),
            None => submit(&ep),
        };
        let expired = ResultObservation::Expired {
            state: TerminalState::Succeeded,
        };
        let mut runtime = ExpiringRuntime {
            starts: 0,
            result: expired.clone(),
        };
        {
            let mut writer = WriterSession::create_new(&store.path(), limit).unwrap();
            let mut backend =
                DurableExecutionBackend::new(&mut writer, &mut runtime, &ep, principal, 100, 200);
            backend.dispatch(&initial).unwrap();
            assert_eq!(
                backend.dispatch(&result),
                Ok(NodeObservation::Result(expired.clone()))
            );
            assert_eq!(
                writer
                    .get(request_id())
                    .unwrap()
                    .unwrap()
                    .legacy_exit_code(),
                None
            );
        }

        runtime.result = ResultObservation::Terminal {
            state: TerminalState::Succeeded,
            output: OutputChunk::new(
                "late private stdout".into(),
                "late private stderr".into(),
                false,
                None,
            ),
            exit_code: Some(0),
            started_at: None,
            finished_at: None,
        };
        for now in [101, 102] {
            let mut writer = WriterSession::open_existing(&store.path(), limit).unwrap();
            let mut backend =
                DurableExecutionBackend::new(&mut writer, &mut runtime, &ep, principal, now, 200);
            let uid = rustix::process::geteuid().as_raw();
            let mut frame = Vec::new();
            if uid == 0 {
                let visible = backend.dispatch(&result).unwrap();
                frame = NodeReply::encode_for(&result, &visible).unwrap();
            } else {
                let receiver =
                    remote_transport::ExecutionReceiver::new(ep.node().clone(), uid).unwrap();
                receiver
                    .serve(
                        result.encode().unwrap().as_slice(),
                        &mut frame,
                        &mut backend,
                    )
                    .unwrap();
            }
            let reply = NodeReply::decode_for(&result, &frame).unwrap();
            assert_eq!(reply.identity().request_id(), request_id());
            assert_eq!(reply.identity().node(), ep.node());
            assert_eq!(reply.identity().profile(), profile);
            assert_eq!(
                reply.observation(),
                &NodeObservation::Result(expired.clone())
            );
            let body = String::from_utf8(frame).unwrap();
            assert!(!body.contains("late private stdout"));
            assert!(!body.contains("late private stderr"));
            assert_eq!(
                backend.dispatch(&initial),
                Ok(NodeObservation::Start(StartObservation::Accepted))
            );
            let stored = writer.get(request_id()).unwrap().unwrap();
            assert_eq!(stored.worker_evidence(), WorkerEvidence::TerminalExpired);
            assert_eq!(stored.legacy_exit_code(), Some(0));
            assert_eq!(stored.updated_at(), 101);
        }
        assert_eq!(runtime.starts, 1);
    }
}
