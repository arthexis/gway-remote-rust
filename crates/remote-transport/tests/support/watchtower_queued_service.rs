//! Disposable coordinator with real loopback writes and separate send tasks.
use super::{LIMIT, NOW, Scratch, enrollment, principal};
use remote_ledger::{
    FrozenPythonHistory, GatewaySendPermit, LedgerError, PythonHealthKind, PythonHealthOwner,
    WriterSession,
};
use remote_protocol::{GatewayExecArgs, NodeId, NodeReply, RequestId};
use remote_transport::{
    ExchangeError,
    watchtower::{
        ExecutionRoutes, PythonObservation, PythonReceiptAuthority, PythonRecovery, PythonSubmit,
        Submission,
    },
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Barrier, mpsc},
    thread,
    time::{Duration, Instant},
};

const ROLE: &str = "GWAY_TEST_QUEUED_SERVICE";
const STORE: &str = "GWAY_TEST_QUEUED_SERVICE_STORE";
const ENDPOINT: &str = "GWAY_TEST_QUEUED_SERVICE_ENDPOINT";
const FENCE: RequestId = RequestId::from_bytes([0xfa; 16]);
const ORDINARY: &str = "ab000000000000000000000000000001";
const PROBE: &str = "ab000000000000000000000000000002";
const FRESH: &str = "ab000000000000000000000000000003";
const PERIODIC: &str = "000000000fc3fc8a29a82d6f4c682214";
// Fixed synthetic names from the checked-out Python authority fixture.
const PLAYGROUND: &str = "gway-880008";
const DEADLINE: Duration = Duration::from_secs(10);

enum Job {
    Ordinary(PythonSubmit),
    Health(PythonHealthOwner, GatewaySendPermit),
}

fn args(id: &str) -> GatewayExecArgs {
    GatewayExecArgs::decode(
        format!(r#"{{"node":"{PLAYGROUND}","request_id":"{id}","command":"true"}}"#).as_bytes(),
    )
    .unwrap()
}

fn health() -> [PythonHealthOwner; 2] {
    [
        PythonHealthOwner {
            request_id: PERIODIC.parse().unwrap(),
            node: "gway-880007".parse().unwrap(),
            kind: PythonHealthKind::Periodic,
        },
        PythonHealthOwner {
            request_id: PROBE.parse().unwrap(),
            node: "gway-001".parse().unwrap(),
            kind: PythonHealthKind::Probe(principal(1).id()),
        },
    ]
}

fn frame(route: &str, id: RequestId) -> String {
    format!("{route} {id}\n")
}

impl Job {
    fn send(self, endpoint: SocketAddr, written: mpsc::Sender<()>, drain_checked: Arc<Barrier>) {
        let deliver = |frame: String| {
            let mut stream = TcpStream::connect_timeout(&endpoint, DEADLINE).unwrap();
            stream.set_write_timeout(Some(DEADLINE)).unwrap();
            stream.set_read_timeout(Some(DEADLINE)).unwrap();
            stream.write_all(frame.as_bytes()).unwrap();
            written.send(()).unwrap();
            drain_checked.wait();
            let mut ack = [0];
            stream.read_exact(&mut ack).unwrap();
            assert_eq!(ack, *b"+");
        };
        match self {
            Self::Ordinary(send) => {
                send.dispatch(|args| deliver(frame("ordinary", args.request_id())))
            }
            Self::Health(owner, permit) => {
                let route = match owner.kind {
                    PythonHealthKind::Periodic => "periodic",
                    PythonHealthKind::Probe(_) => "probe",
                };
                deliver(frame(route, owner.request_id));
                drop(permit);
            }
        }
    }
}

struct MissingReceipt;

impl PythonReceiptAuthority for MissingReceipt {
    fn result(
        &self,
        caller: remote_auth::AuthorizedPrincipal,
        node: &NodeId,
        id: RequestId,
    ) -> Result<Option<NodeReply>, ExchangeError> {
        assert_eq!(caller.id(), principal(1).id());
        assert_eq!(node.as_str(), PLAYGROUND);
        assert_eq!(id, ORDINARY.parse().unwrap());
        Ok(None)
    }
}

fn service(path: &Path, endpoint: SocketAddr, scenario: &str) {
    assert!(endpoint.ip().is_loopback());
    let (push, pull) = mpsc::sync_channel(3);
    let mut writer = WriterSession::open_gateway(path, LIMIT).unwrap();
    let routes = ExecutionRoutes::default();
    let caller = principal(1);
    let Submission::Python(send) = routes
        .submit(&enrollment(), caller, &mut writer, args(ORDINARY), NOW)
        .unwrap()
    else {
        panic!("ordinary sender did not receive its first assignment");
    };
    push.send(Job::Ordinary(send)).unwrap();
    for owner in health() {
        let permit = writer
            .claim_python_health_dispatch(&owner)
            .unwrap()
            .unwrap();
        push.send(Job::Health(owner, permit)).unwrap();
    }
    drop(push);

    writer.begin_gateway_drain().unwrap();
    assert_eq!(
        writer.rollback_gateway_to_python(),
        Err(LedgerError::WriterBusy)
    );
    if scenario == "before" {
        // The claims and draining phase are durable, but no receiver has seen a send.
        std::process::exit(73);
    }

    if scenario == "discard" {
        drop(pull);
        writer.rollback_gateway_to_python().unwrap();
        return;
    }

    let drain_checked = Arc::new(Barrier::new(4));
    let (written, deliveries) = mpsc::channel();
    let workers: Vec<_> = pull
        .into_iter()
        .map(|job| {
            let written = written.clone();
            let drain_checked = Arc::clone(&drain_checked);
            thread::spawn(move || job.send(endpoint, written, drain_checked))
        })
        .collect();
    drop(written);
    for _ in 0..3 {
        deliveries.recv_timeout(DEADLINE).unwrap();
    }
    assert_eq!(
        writer.rollback_gateway_to_python(),
        Err(LedgerError::WriterBusy)
    );
    if scenario == "after" {
        // All writes reached the kernel. The parent waits for the frames and
        // withholds ACKs. Process exit skips worker and permit destructors.
        std::process::exit(74);
    }

    drain_checked.wait();
    for worker in workers {
        worker.join().unwrap();
    }
    writer.rollback_gateway_to_python().unwrap();
}

fn stage(directory: &Scratch, authority: &Path) -> RequestId {
    let source = directory.0.join("python.sqlite3");
    let fixture = include_str!("../../../remote-ledger/tests/support/python_history_v7_fixture.py");
    let output = Command::new("python3")
        .args(["-B", "-c", fixture])
        .arg(&source)
        .arg("prepare")
        .env("PYTHONPATH", authority)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let reader = FrozenPythonHistory::open(&source, FENCE, LIMIT).unwrap();
    let nodes = ["gway-001", "gway-880007", PLAYGROUND].map(|node| node.parse().unwrap());
    let mut writer = reader
        .create_gateway(
            &directory.ledger(),
            LIMIT,
            reader.owners(),
            reader.health_owners(),
            &nodes,
        )
        .unwrap();
    reader
        .release_gateway(&mut writer, &"gway-880009".parse().unwrap())
        .unwrap();
    writer.ledger_id()
}

fn accept(listener: &TcpListener) -> TcpStream {
    let deadline = Instant::now() + DEADLINE;
    loop {
        match listener.accept() {
            Ok((stream, peer)) => {
                assert!(peer.ip().is_loopback());
                stream.set_read_timeout(Some(DEADLINE)).unwrap();
                stream.set_write_timeout(Some(DEADLINE)).unwrap();
                return stream;
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("receiver could not accept lab sender: {error}"),
        }
    }
}

#[test]
fn queued_service_drains_or_recovers_three_real_senders() {
    if let Ok(scenario) = std::env::var(ROLE) {
        service(
            &PathBuf::from(std::env::var_os(STORE).unwrap()),
            std::env::var(ENDPOINT).unwrap().parse().unwrap(),
            &scenario,
        );
        return;
    }
    let Some(authority) = std::env::var_os("GWAY_TEST_PYTHON_V7").map(PathBuf::from) else {
        return;
    };
    for (scenario, exit) in [("before", 73), ("after", 74), ("clean", 0), ("discard", 0)] {
        let directory = Scratch::new();
        let ledger_id = stage(&directory, &authority);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "watchtower_cutover::queued_service::queued_service_drains_or_recovers_three_real_senders"])
            .env(ROLE, scenario)
            .env(STORE, directory.ledger())
            .env(ENDPOINT, listener.local_addr().unwrap().to_string())
            .spawn()
            .unwrap();

        let mut seen = Vec::new();
        if matches!(scenario, "after" | "clean") {
            for _ in 0..3 {
                let mut receiver = BufReader::new(accept(&listener));
                let mut line = String::new();
                receiver.read_line(&mut line).unwrap();
                seen.push(line);
                if scenario == "clean" {
                    receiver.get_mut().write_all(b"+").unwrap();
                }
            }
        }
        assert_eq!(child.wait().unwrap().code(), Some(exit));
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        seen.sort();
        let expected = [
            frame("ordinary", ORDINARY.parse().unwrap()),
            frame("periodic", PERIODIC.parse().unwrap()),
            frame("probe", PROBE.parse().unwrap()),
        ];
        if matches!(scenario, "before" | "discard") {
            assert!(seen.is_empty());
        } else {
            assert_eq!(seen, expected);
        }

        let mut writer = WriterSession::open_gateway(&directory.ledger(), LIMIT).unwrap();
        assert_eq!(writer.ledger_id(), ledger_id);
        writer.rollback_gateway_to_python().unwrap();
        let caller = principal(1);
        let node: NodeId = PLAYGROUND.parse().unwrap();
        let routes = ExecutionRoutes::default();
        assert!(matches!(
            routes.submit(&enrollment(), caller, &mut writer, args(ORDINARY), NOW),
            Ok(Submission::PythonPrior(_))
        ));
        let recovery =
            PythonRecovery::load(&writer, caller, &node, ORDINARY.parse().unwrap()).unwrap();
        // A delivered frame is not a correlated terminal receipt.
        assert_eq!(
            recovery.reconcile(caller, &MissingReceipt),
            Ok(PythonObservation::Uncertain)
        );
        for owner in health() {
            assert_eq!(
                writer.python_health_owner(owner.request_id).unwrap(),
                Some(owner.clone())
            );
            assert!(
                writer
                    .claim_python_health_dispatch(&owner)
                    .unwrap()
                    .is_none()
            );
        }
        assert!(matches!(
            routes.submit(&enrollment(), caller, &mut writer, args(FRESH), NOW),
            Ok(Submission::Python(_))
        ));
    }
}
