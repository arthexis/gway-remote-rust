use remote_auth::{
    AuthError, AuthenticatedNodeCall, AuthorizedPrincipal, CoreAccess, CredentialId,
    CredentialRecord, CredentialScope, CredentialSnapshot, EnrollmentSnapshot, HostKeyFingerprint,
    NodeClass, NodeEnrollment, NodeIntent, ObservedPeer, PinnedEndpoint, PrincipalId, RequestKind,
    RequestOwner, RuntimeBoundary, authorize_core, resolve_node_route,
};
use remote_protocol::{NodeId, RequestId};
use std::{cell::RefCell, net::Ipv4Addr};

const NOW: i64 = 1_800_000_000;
const NODE: &str = "synthetic-node-a";
const OTHER_NODE: &str = "synthetic-node-b";
const ADDRESS: Ipv4Addr = Ipv4Addr::new(10, 254, 11, 7);
const MOVED: Ipv4Addr = Ipv4Addr::new(10, 254, 11, 8);
const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const OTHER_KEY: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

struct SyntheticCredential {
    id: CredentialId,
    scope: CredentialScope,
}

impl CredentialSnapshot for SyntheticCredential {
    fn authenticate_leaf(&self, presented: &str) -> Result<CredentialId, AuthError> {
        assert_eq!(presented, "synthetic authority");
        Ok(self.id)
    }

    fn record(&self, id: CredentialId) -> Result<Option<CredentialRecord>, AuthError> {
        assert_eq!(id, self.id);
        Ok(Some(CredentialRecord {
            id: self.id,
            scope: self.scope,
            expires_at: NOW + 300,
            revoked: false,
            parent: None,
        }))
    }

    fn operator_binding(&self, root: CredentialId) -> Result<Option<PrincipalId>, AuthError> {
        assert_eq!(root, self.id);
        Ok(None)
    }
}

fn subject(id: u8, scope: CredentialScope, access: CoreAccess) -> AuthorizedPrincipal {
    let snapshot = SyntheticCredential {
        id: format!("{id:024x}").parse().unwrap(),
        scope,
    };
    authorize_core(&snapshot, "synthetic authority", access, NOW).unwrap()
}

fn operator(access: CoreAccess) -> AuthorizedPrincipal {
    subject(1, CredentialScope::Execute, access)
}

fn endpoint(name: &str, address: Ipv4Addr, key: &str) -> PinnedEndpoint {
    PinnedEndpoint::new(name.parse().unwrap(), address, key.parse().unwrap()).unwrap()
}

fn target() -> PinnedEndpoint {
    endpoint(NODE, ADDRESS, KEY)
}

fn attested(endpoint: PinnedEndpoint, class: NodeClass, valid_until: i64) -> NodeEnrollment {
    NodeEnrollment::Attested {
        endpoint,
        class,
        identity_valid_until: valid_until,
    }
}

struct Inventory {
    answer: RefCell<Result<Option<NodeEnrollment>, AuthError>>,
    reads: RefCell<Vec<NodeId>>,
}

impl Inventory {
    fn new(answer: Result<Option<NodeEnrollment>, AuthError>) -> Self {
        Self {
            answer: RefCell::new(answer),
            reads: RefCell::new(Vec::new()),
        }
    }

    fn live(endpoint: PinnedEndpoint, class: NodeClass) -> Self {
        Self::new(Ok(Some(attested(endpoint, class, NOW + 30))))
    }
}

impl EnrollmentSnapshot for Inventory {
    fn resolve(&self, node: &NodeId) -> Result<Option<NodeEnrollment>, AuthError> {
        self.reads.borrow_mut().push(node.clone());
        self.answer.borrow().clone()
    }
}

fn authenticate_call(
    target: PinnedEndpoint,
    class: NodeClass,
    caller: AuthorizedPrincipal,
    intent: NodeIntent,
) -> AuthenticatedNodeCall {
    let inventory = Inventory::live(target.clone(), class);
    resolve_node_route(&inventory, caller, target.node(), intent, NOW)
        .unwrap()
        .authenticate_peer(
            &inventory,
            caller,
            &ObservedPeer::from_verified_transport(target),
            NOW,
        )
        .unwrap()
}

fn request_id(n: u8) -> RequestId {
    format!("{n:032x}").parse().unwrap()
}

#[test]
fn endpoints_enforce_wireguard_address_and_canonical_pinned_key_shapes() {
    for bad in [
        "0123456789abcdef",
        &KEY.to_uppercase(),
        &format!("{KEY} "),
        &format!("z{}", &KEY[1..]),
    ] {
        assert_eq!(
            bad.parse::<HostKeyFingerprint>(),
            Err(AuthError::InvalidEndpoint)
        );
    }

    for address in [
        Ipv4Addr::new(9, 254, 11, 7),
        Ipv4Addr::new(11, 254, 11, 7),
        Ipv4Addr::new(192, 0, 2, 7),
    ] {
        assert_eq!(
            PinnedEndpoint::new(NODE.parse().unwrap(), address, KEY.parse().unwrap()),
            Err(AuthError::InvalidEndpoint)
        );
    }
    let synthetic = target();
    assert_eq!(synthetic.node().as_str(), NODE);
    assert_eq!(synthetic.address(), ADDRESS);
    assert_eq!(synthetic.host_key(), KEY.parse().unwrap());
    assert!(!format!("{synthetic:?} {:?}", synthetic.host_key()).contains(KEY));
    assert!(!format!("{synthetic:?}").contains(&ADDRESS.to_string()));
}

#[test]
fn routing_fails_closed_for_untrusted_missing_or_inactive_enrollment() {
    let requested = target();
    let actor = operator(CoreAccess::Execute);
    for (answer, expected) in [
        (
            Err(AuthError::EnrollmentUnavailable),
            AuthError::EnrollmentUnavailable,
        ),
        (Ok(None), AuthError::NodeNotEnrolled),
        (
            Ok(Some(NodeEnrollment::RegisteredOnly)),
            AuthError::NodeNotEnrolled,
        ),
        (
            Ok(Some(NodeEnrollment::Revoked)),
            AuthError::NodeNotEnrolled,
        ),
        (
            Ok(Some(attested(requested.clone(), NodeClass::Managed, NOW))),
            AuthError::NodeIdentityExpired,
        ),
        (
            Ok(Some(attested(
                requested.clone(),
                NodeClass::Managed,
                NOW - 1,
            ))),
            AuthError::NodeIdentityExpired,
        ),
        (
            Ok(Some(attested(
                endpoint(OTHER_NODE, ADDRESS, KEY),
                NodeClass::Managed,
                NOW + 1,
            ))),
            AuthError::PeerMismatch,
        ),
    ] {
        let inventory = Inventory::new(answer);
        assert_eq!(
            resolve_node_route(
                &inventory,
                actor,
                requested.node(),
                NodeIntent::OrdinaryExecution,
                NOW
            ),
            Err(expected)
        );
        assert_eq!(
            inventory.reads.borrow().as_slice(),
            [requested.node().clone()]
        );
    }
    let current = Inventory::new(Ok(Some(attested(
        requested.clone(),
        NodeClass::Managed,
        NOW + 1,
    ))));
    assert!(
        resolve_node_route(
            &current,
            actor,
            requested.node(),
            NodeIntent::OrdinaryExecution,
            NOW
        )
        .is_ok()
    );
}

#[test]
fn the_current_access_decision_must_match_the_intent_before_inventory_lookup() {
    let inventory = Inventory::live(target(), NodeClass::Managed);
    let reader = subject(2, CredentialScope::Read, CoreAccess::Read);
    let observer = subject(3, CredentialScope::Observer, CoreAccess::Read);
    for actor in [reader, observer] {
        for intent in [
            NodeIntent::OrdinaryExecution,
            NodeIntent::ProfiledExecution,
            NodeIntent::ProviderExecute,
            NodeIntent::DeploymentExecute,
        ] {
            assert_eq!(
                resolve_node_route(&inventory, actor, target().node(), intent, NOW),
                Err(AuthError::ScopeDenied)
            );
        }
    }
    assert_eq!(
        resolve_node_route(
            &inventory,
            operator(CoreAccess::Execute),
            target().node(),
            NodeIntent::ProviderRead,
            NOW
        ),
        Err(AuthError::ScopeDenied)
    );
    assert!(inventory.reads.borrow().is_empty());
    for actor in [reader, observer, operator(CoreAccess::Read)] {
        for intent in [NodeIntent::ProviderRead, NodeIntent::DeploymentPreview] {
            let route =
                resolve_node_route(&inventory, actor, target().node(), intent, NOW).unwrap();
            assert_eq!(route.principal(), actor.id());
            assert_eq!(route.intent(), intent);
        }
    }
}

#[test]
fn enrolled_class_preserves_ordinary_relay_runtime_and_provider_only_ceiling() {
    use NodeClass::{Managed, ProviderOnly, RestrictedRelay};
    use NodeIntent::{
        DeploymentExecute, DeploymentPreview, OrdinaryExecution, ProfiledExecution,
        ProviderExecute, ProviderRead,
    };
    let intents = [
        OrdinaryExecution,
        ProfiledExecution,
        ProviderRead,
        ProviderExecute,
        DeploymentPreview,
        DeploymentExecute,
    ];
    for (class, expected) in [
        (
            Managed,
            [
                Ok(Some(RuntimeBoundary::Managed)),
                Ok(Some(RuntimeBoundary::Managed)),
                Ok(None),
                Ok(None),
                Ok(None),
                Ok(None),
            ],
        ),
        (
            RestrictedRelay,
            [
                Ok(Some(RuntimeBoundary::RestrictedRelay)),
                Err(AuthError::NodeRouteDenied),
                Ok(None),
                Ok(None),
                Ok(None),
                Ok(None),
            ],
        ),
        (
            ProviderOnly,
            [
                Err(AuthError::NodeRouteDenied),
                Err(AuthError::NodeRouteDenied),
                Ok(None),
                Ok(None),
                Err(AuthError::NodeRouteDenied),
                Err(AuthError::NodeRouteDenied),
            ],
        ),
    ] {
        let node = target();
        let inventory = Inventory::live(node.clone(), class);
        for (intent, boundary) in intents.into_iter().zip(expected) {
            let route = resolve_node_route(
                &inventory,
                operator(intent.required_access()),
                node.node(),
                intent,
                NOW,
            );
            assert_eq!(
                route
                    .as_ref()
                    .map(|route| route.runtime_boundary())
                    .map_err(|error| *error),
                boundary,
                "{class:?} {intent:?}"
            );
            if let Ok(route) = route {
                assert_eq!(route.endpoint(), &node);
                assert_eq!(route.class(), class);
            }
        }
    }
}

#[test]
fn provider_and_deployment_routes_are_not_generic_runtime_or_request_admission() {
    for intent in [
        NodeIntent::ProviderRead,
        NodeIntent::ProviderExecute,
        NodeIntent::DeploymentPreview,
        NodeIntent::DeploymentExecute,
    ] {
        let actor = operator(intent.required_access());
        let call = authenticate_call(target(), NodeClass::RestrictedRelay, actor, intent);
        assert_eq!(call.route().runtime_boundary(), None);
        let recorded_owner = call.bind_new_request(request_id(1));
        if intent == NodeIntent::DeploymentExecute {
            // Durable ownership identity says nothing about the provider's deployment permission.
            assert_eq!(recorded_owner.unwrap().kind(), RequestKind::Deployment);
        } else {
            assert_eq!(recorded_owner, Err(AuthError::NodeRouteDenied));
        }
    }
}

#[test]
fn invoked_peer_must_match_node_address_and_key() {
    let node = target();
    let actor = operator(CoreAccess::Execute);
    let inventory = Inventory::live(node.clone(), NodeClass::Managed);
    let planned = resolve_node_route(
        &inventory,
        actor,
        node.node(),
        NodeIntent::OrdinaryExecution,
        NOW,
    )
    .unwrap();

    for observed in [
        endpoint(OTHER_NODE, ADDRESS, KEY),
        endpoint(NODE, MOVED, KEY),
        endpoint(NODE, ADDRESS, OTHER_KEY),
    ] {
        assert_eq!(
            planned.clone().authenticate_peer(
                &inventory,
                actor,
                &ObservedPeer::from_verified_transport(observed),
                NOW
            ),
            Err(AuthError::PeerMismatch)
        );
    }
    let verified = planned
        .authenticate_peer(
            &inventory,
            actor,
            &ObservedPeer::from_verified_transport(node.clone()),
            NOW,
        )
        .unwrap();
    assert_eq!(verified.route().endpoint(), &node);
    assert_eq!(inventory.reads.borrow().len(), 5);
}

#[test]
fn peer_authentication_re_resolves_enrollment_before_using_a_planned_route() {
    let actor = operator(CoreAccess::Execute);
    let node = target();
    let inventory = Inventory::live(node.clone(), NodeClass::Managed);
    let planned = resolve_node_route(
        &inventory,
        actor,
        node.node(),
        NodeIntent::OrdinaryExecution,
        NOW,
    )
    .unwrap();
    let observed = ObservedPeer::from_verified_transport(node.clone());

    for (fresh, expected) in [
        (
            Err(AuthError::EnrollmentUnavailable),
            AuthError::EnrollmentUnavailable,
        ),
        (
            Ok(Some(NodeEnrollment::Revoked)),
            AuthError::NodeNotEnrolled,
        ),
        (
            Ok(Some(attested(node.clone(), NodeClass::Managed, NOW + 1))),
            AuthError::NodeIdentityExpired,
        ),
        (
            Ok(Some(attested(
                endpoint(NODE, MOVED, KEY),
                NodeClass::Managed,
                NOW + 30,
            ))),
            AuthError::PeerMismatch,
        ),
        (
            Ok(Some(attested(
                endpoint(NODE, ADDRESS, OTHER_KEY),
                NodeClass::Managed,
                NOW + 30,
            ))),
            AuthError::PeerMismatch,
        ),
        (
            Ok(Some(attested(
                node.clone(),
                NodeClass::RestrictedRelay,
                NOW + 30,
            ))),
            AuthError::PeerMismatch,
        ),
    ] {
        *inventory.answer.borrow_mut() = fresh;
        assert_eq!(
            planned
                .clone()
                .authenticate_peer(&inventory, actor, &observed, NOW + 1),
            Err(expected)
        );
    }

    *inventory.answer.borrow_mut() = Ok(Some(attested(node, NodeClass::Managed, NOW + 30)));
    let outsider = subject(2, CredentialScope::Execute, CoreAccess::Execute);
    assert_eq!(
        planned
            .clone()
            .authenticate_peer(&inventory, outsider, &observed, NOW + 1),
        Err(AuthError::PeerMismatch)
    );
    assert_eq!(
        planned.authenticate_peer(&inventory, operator(CoreAccess::Read), &observed, NOW + 1),
        Err(AuthError::ScopeDenied)
    );
}

#[test]
fn followup_binds_original_id_principal_node_key_and_request_family() {
    use NodeIntent::{DeploymentExecute, OrdinaryExecution, ProfiledExecution};
    let actor = operator(CoreAccess::Execute);
    let id = request_id(7);
    let families = [
        (OrdinaryExecution, RequestKind::OrdinaryExecution),
        (ProfiledExecution, RequestKind::ProfiledExecution),
        (DeploymentExecute, RequestKind::Deployment),
    ];
    for (intent, kind) in families {
        let call = authenticate_call(target(), NodeClass::Managed, actor, intent);
        let owner = call.bind_new_request(id).unwrap();
        assert_eq!(owner.request_id(), id);
        assert_eq!(owner.principal(), actor.id());
        assert_eq!(owner.node().as_str(), NODE);
        assert_eq!(owner.host_key(), KEY.parse().unwrap());
        assert_eq!(owner.kind(), kind);
        assert_eq!(owner.verify_followup(&call, id), Ok(()));
        assert_eq!(
            owner.verify_followup(&call, request_id(8)),
            Err(AuthError::RequestOwnershipMismatch)
        );

        for (other_intent, other_kind) in families {
            if kind != other_kind {
                let wrong_family =
                    authenticate_call(target(), NodeClass::Managed, actor, other_intent);
                assert_eq!(
                    owner.verify_followup(&wrong_family, id),
                    Err(AuthError::RequestOwnershipMismatch)
                );
            }
        }
        for nonowner_intent in [
            NodeIntent::ProviderRead,
            NodeIntent::ProviderExecute,
            NodeIntent::DeploymentPreview,
        ] {
            let route_only = authenticate_call(
                target(),
                NodeClass::Managed,
                operator(nonowner_intent.required_access()),
                nonowner_intent,
            );
            assert_eq!(
                owner.verify_followup(&route_only, id),
                Err(AuthError::RequestOwnershipMismatch)
            );
        }

        for (peer, caller) in [
            (
                target(),
                subject(2, CredentialScope::Execute, CoreAccess::Execute),
            ),
            (endpoint(OTHER_NODE, ADDRESS, KEY), actor),
            (endpoint(NODE, ADDRESS, OTHER_KEY), actor),
        ] {
            let mismatched = authenticate_call(peer, NodeClass::Managed, caller, intent);
            assert_eq!(
                owner.verify_followup(&mismatched, id),
                Err(AuthError::RequestOwnershipMismatch)
            );
        }
    }
}

#[test]
fn followup_accepts_a_new_current_address_after_peer_revalidation_with_original_key() {
    let actor = operator(CoreAccess::Execute);
    let node = target();
    let id = request_id(7);
    let intent = NodeIntent::OrdinaryExecution;
    let original = authenticate_call(node.clone(), NodeClass::Managed, actor, intent);
    let owner = RequestOwner::from_trusted_ledger(
        id,
        actor.id(),
        node.node().clone(),
        node.host_key(),
        RequestKind::OrdinaryExecution,
    );
    assert_eq!(original.bind_new_request(id), Ok(owner.clone()));

    let moved = endpoint(NODE, MOVED, KEY);
    let inventory = Inventory::live(moved.clone(), NodeClass::Managed);
    let fresh = resolve_node_route(&inventory, actor, moved.node(), intent, NOW + 1).unwrap();
    assert_eq!(
        fresh.clone().authenticate_peer(
            &inventory,
            actor,
            &ObservedPeer::from_verified_transport(node),
            NOW + 1
        ),
        Err(AuthError::PeerMismatch)
    );
    let current = fresh
        .authenticate_peer(
            &inventory,
            actor,
            &ObservedPeer::from_verified_transport(moved),
            NOW + 1,
        )
        .unwrap();
    assert_eq!(current.route().endpoint().address(), MOVED);
    assert_eq!(owner.verify_followup(&current, id), Ok(()));
}
