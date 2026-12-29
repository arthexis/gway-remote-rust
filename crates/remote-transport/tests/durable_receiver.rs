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
