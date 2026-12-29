use super::{Credentials, Enrollment, KEY, LIMIT, NODE, NOW, Scratch};
use remote_auth::{AuthError, AuthorizedPrincipal, CoreAccess, PinnedEndpoint, authorize_core};
use remote_ledger::{HistoricalPythonOwner, PythonOwnership, WriterSession};
use remote_protocol::{
    GatewayExecArgs, LegacyCursor, LegacyOperation, LegacyRequest, NodeId, NodeReply, RequestId,
};
use remote_transport::{
    ExchangeError,
    watchtower::{
        ExecutionRoutes, PythonObservation, PythonReceiptAuthority, PythonRecovery, RouteError,
        Submission,
    },
};
use std::{cell::Cell, net::Ipv4Addr, path::PathBuf, process::Command};

const HISTORICAL: &str = "bb000000000000000000000000000001";
const LOST_HANDOFF: &str = "bb000000000000000000000000000002";
const NEW: &str = "bb000000000000000000000000000003";
const CHILD_STORE: &str = "GWAY_TEST_PYTHON_CUTOVER_STORE";

fn principal(id: u8) -> AuthorizedPrincipal {
    authorize_core(
        &Credentials(format!("{id:024x}").parse().unwrap()),
        "synthetic-authority",
        CoreAccess::Execute,
        NOW,
    )
    .unwrap()
}

fn args(id: &str) -> GatewayExecArgs {
    GatewayExecArgs::decode(
        format!(r#"{{"node":"{NODE}","request_id":"{id}","command":"exit 0"}}"#).as_bytes(),
    )
    .unwrap()
}

fn enrollment() -> Enrollment {
    Enrollment(
        PinnedEndpoint::new(
            NODE.parse().unwrap(),
            Ipv4Addr::new(10, 254, 99, 6),
            KEY.parse().unwrap(),
        )
        .unwrap(),
        false,
    )
}

struct OriginalPython {
    calls: Cell<usize>,
    last_requested: Cell<Option<RequestId>>,
    receipt_id: Option<RequestId>,
}

impl PythonReceiptAuthority for OriginalPython {
    fn result(
        &self,
        caller: AuthorizedPrincipal,
        node: &NodeId,
        id: RequestId,
    ) -> Result<Option<NodeReply>, ExchangeError> {
        assert_eq!(caller.id(), principal(1).id());
        assert_eq!(node.as_str(), NODE);
        self.calls.set(self.calls.get() + 1);
        self.last_requested.set(Some(id));
        Ok(self.receipt_id.map(|receipt_id| {
            let request = LegacyRequest::new(
                node.clone(), receipt_id, LegacyOperation::Result { cursor: LegacyCursor::new(0).unwrap() },
            );
            NodeReply::decode_for(
                &request,
                format!(
                    r#"{{"node":"{NODE}","request_id":"{receipt_id}","schema":1,"status":"succeeded","stdout":"","stderr":"","truncated":false,"cursor":null,"exit_code":0,"started_at":null,"finished_at":null}}"#
                ).as_bytes(),
            ).unwrap()
        }))
    }
}

#[test]
fn cutover_keeps_history_and_reopens_a_python_assignment_without_a_receipt() {
    let selected = enrollment();
    let caller = principal(1);
    if let Some(path) = std::env::var_os(CHILD_STORE) {
        let mut writer = WriterSession::open_gateway(&PathBuf::from(path), LIMIT).unwrap();
        assert!(matches!(
            ExecutionRoutes::default().submit(
                &selected,
                caller,
                &mut writer,
                args(LOST_HANDOFF),
                NOW
            ),
            Ok(Submission::Python(_))
        ));
        // Stop before the dispatcher receives the args, without closing the
        // writer from Rust. Only committed SQLite ownership can survive.
        std::process::exit(73);
    }

    let scratch = Scratch::new();
    let path = scratch.ledger();
    let node: NodeId = NODE.parse().unwrap();
    let historical: RequestId = HISTORICAL.parse().unwrap();
    let writer = WriterSession::create_gateway(
        &path,
        LIMIT,
        &[HistoricalPythonOwner {
            request_id: historical,
            principal: caller.id(),
            node: node.clone(),
        }],
    )
    .unwrap();
    drop(writer);

    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "watchtower_cutover::cutover_keeps_history_and_reopens_a_python_assignment_without_a_receipt"])
        .env(CHILD_STORE, &path)
        .output()
        .unwrap();
    assert_eq!(child.status.code(), Some(73), "{child:?}");

    let mut writer = WriterSession::open_gateway(&path, LIMIT).unwrap();
    let routes = ExecutionRoutes::with_pilot(node.clone());
    let Submission::PythonPrior(history) = routes
        .submit(&selected, caller, &mut writer, args(HISTORICAL), NOW)
        .unwrap()
    else {
        panic!("a historical Python ID must not be sent to a dispatcher");
    };
    let Submission::PythonPrior(lost) = routes
        .submit(&selected, caller, &mut writer, args(LOST_HANDOFF), NOW)
        .unwrap()
    else {
        panic!("a committed Python ID must not be sent to a dispatcher again");
    };
    assert_eq!(history.ownership(), PythonOwnership::Historical);
    assert_eq!(lost.ownership(), PythonOwnership::Assigned);
    assert_eq!(
        lost,
        PythonRecovery::load(&writer, caller, &node, lost.request_id()).unwrap()
    );

    let original = OriginalPython {
        calls: Cell::new(0),
        last_requested: Cell::new(None),
        receipt_id: Some(historical),
    };
    assert!(matches!(
        history.reconcile(caller, &original),
        Ok(PythonObservation::Observed(_))
    ));
    assert_eq!(
        lost.reconcile(caller, &original),
        Err(RouteError::Exchange(ExchangeError::Uncertain))
    );
    let missing = OriginalPython {
        calls: Cell::new(0),
        last_requested: Cell::new(None),
        receipt_id: None,
    };
    assert_eq!(
        lost.reconcile(caller, &missing),
        Ok(PythonObservation::Uncertain)
    );
    assert_eq!(
        lost.reconcile(principal(2), &missing),
        Err(RouteError::Authority(AuthError::RequestOwnershipMismatch))
    );
    assert_eq!(original.last_requested.get(), Some(lost.request_id()));
    assert_eq!(missing.calls.get(), 1);
    assert_eq!(missing.last_requested.get(), Some(lost.request_id()));

    let default = ExecutionRoutes::default();
    assert!(matches!(
        default.submit(&selected, caller, &mut writer, args(NEW), NOW),
        Ok(Submission::Python(_))
    ));
    assert!(matches!(
        routes.submit(&selected, caller, &mut writer, args(NEW), NOW),
        Ok(Submission::PythonPrior(_))
    ));
}

#[test]
fn conflicting_historical_owners_leave_no_openable_gateway_store() {
    let scratch = Scratch::new();
    let path = scratch.ledger();
    let history = |caller| HistoricalPythonOwner {
        request_id: HISTORICAL.parse().unwrap(),
        principal: principal(caller).id(),
        node: NODE.parse().unwrap(),
    };
    assert!(WriterSession::create_gateway(&path, LIMIT, &[history(1), history(2)]).is_err());
    assert!(WriterSession::open_gateway(&path, LIMIT).is_err());
}

#[cfg(target_os = "linux")]
#[path = "watchtower_queued_service.rs"]
mod queued_service;
