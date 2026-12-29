#![cfg(target_os = "linux")]

use remote_protocol::{
    CancelObservation, LegacyRequest, NodeObservation, OutputChunk, ResultObservation,
    TerminalState,
};
use remote_transport::{ExecutionReceiver, LegacyExecutionBackend, ReceiveError};
use std::io::{self, Read};

const NODE: &str = "gway-987654321";
const ID: &str = "01010101010101010101010101010101";

struct Backend {
    calls: usize,
    reply: Result<NodeObservation, &'static str>,
}

impl LegacyExecutionBackend for Backend {
    type Error = &'static str;

    fn dispatch(&mut self, _: &LegacyRequest) -> Result<NodeObservation, Self::Error> {
        self.calls += 1;
        self.reply.clone()
    }
}

fn receiver() -> Option<ExecutionReceiver> {
    let uid = rustix::process::geteuid().as_raw();
    (uid != 0).then(|| ExecutionReceiver::new(NODE.parse().unwrap(), uid).unwrap())
}

fn frame(op: &str, node: &str, id: &str, fields: &str) -> String {
    format!(r#"{{"operation":"{op}","node":"{node}","request_id":"{id}"{fields}}}"#)
}

#[test]
fn wrong_effective_uid_cannot_read_or_dispatch() {
    struct Unread;
    impl Read for Unread {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            panic!("rejected identity must not read input");
        }
    }

    let uid = rustix::process::geteuid().as_raw();
    let wrong = if uid == 1 { 2 } else { 1 };
    let rx = ExecutionReceiver::new(NODE.parse().unwrap(), wrong).unwrap();
    assert!(matches!(
        ExecutionReceiver::new(NODE.parse().unwrap(), 0),
        Err(ReceiveError::Identity)
    ));
    let mut backend = Backend {
        calls: 0,
        reply: Err("private fixture detail"),
    };
    let mut out = Vec::new();
    assert!(matches!(
        rx.serve(Unread, &mut out, &mut backend),
        Err(ReceiveError::Identity)
    ));
    assert_eq!(backend.calls, 0);
    assert!(out.is_empty());
}

#[test]
fn receiver_rejects_unrecognized_or_inconsistent_frames_before_backend() {
    let Some(rx) = receiver() else { return };
    let mut backend = Backend {
        calls: 0,
        reply: Err("private fixture detail"),
    };
    for raw in [
        frame("cancel", "gway-987654322", ID, ""),
        // Pinned Python periodic_health_contract.request_id(node, 42).
        frame("cancel", NODE, "00000000002a0f67fb02f2a07b4b2586", ""),
        frame("limits", NODE, ID, ""),
        frame("cancel", NODE, ID, r#","command":"synthetic"#),
        frame("cancel", NODE, ID, r#","operation":"cancel"#),
        frame(
            "cancel_profile",
            NODE,
            ID,
            r#","profile_version":2,"runtime_seconds":300,"memory_max_bytes":134217728"#,
        ),
        frame(
            "cancel_profile",
            NODE,
            ID,
            r#","profile_version":3,"runtime_seconds":300"#,
        ),
        frame(
            "cancel_profile",
            NODE,
            ID,
            r#","profile_version":3,"runtime_seconds":300,"memory_max_bytes":1"#,
        ),
        frame("shell", NODE, ID, r#","command":"synthetic"#),
        format!(
            "{}{}",
            frame("cancel", NODE, ID, ""),
            frame("cancel", NODE, ID, "")
        ),
        " ".repeat(65_537),
    ] {
        let mut out = Vec::new();
        assert!(rx.serve(raw.as_bytes(), &mut out, &mut backend).is_err());
        assert!(out.is_empty());
    }
    assert_eq!(backend.calls, 0);
}

#[test]
fn backend_errors_and_incompatible_observations_emit_no_receipt() {
    let Some(rx) = receiver() else { return };
    let request = frame("cancel", NODE, ID, "");
    for reply in [
        Err("private fixture detail"),
        Ok(NodeObservation::Result(ResultObservation::Terminal {
            state: TerminalState::Succeeded,
            output: OutputChunk::new("private fixture output".into(), String::new(), false, None),
            exit_code: Some(0),
            started_at: None,
            finished_at: None,
        })),
        Ok(NodeObservation::Cancel(CancelObservation::Requested)),
    ] {
        let should_return = matches!(reply, Ok(NodeObservation::Cancel(_)));
        let mut backend = Backend { calls: 0, reply };
        let mut out = Vec::new();
        let response = rx.serve(request.as_bytes(), &mut out, &mut backend);
        assert_eq!(backend.calls, 1);
        if should_return {
            response.unwrap();
            let wire = LegacyRequest::decode(request.as_bytes()).unwrap();
            let receipt = remote_protocol::NodeReply::decode_for(&wire, &out).unwrap();
            assert_eq!(
                receipt.observation(),
                &NodeObservation::Cancel(CancelObservation::Requested)
            );
        } else {
            assert!(!format!("{:?}", response.unwrap_err()).contains("private fixture"));
            assert!(out.is_empty());
        }
    }
}
