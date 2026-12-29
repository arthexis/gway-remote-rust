//! Single current node enrollment and authenticated route binding. Pure types:
//! the trusted inventory/transport adapters must supply actual enrollment and
//! cryptographic peer evidence. No routing from caller-supplied addresses.
use crate::{AuthError, AuthorizedPrincipal, CoreAccess, PrincipalId};
use remote_protocol::{NodeId, RequestId, Sha256Digest};
use std::{fmt, net::Ipv4Addr, num::NonZeroU16, str::FromStr};

/// SSH host-key SHA-256 is not a command digest or Git revision.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct HostKeyFingerprint(Sha256Digest);
impl HostKeyFingerprint {
    /// Persist the fingerprint in trusted request ownership records; not a private key.
    pub const fn storage_digest(self) -> Sha256Digest {
        self.0
    }
}
impl FromStr for HostKeyFingerprint {
    type Err = AuthError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value
            .parse()
            .map(Self)
            .map_err(|_| AuthError::InvalidEndpoint)
    }
}
impl fmt::Debug for HostKeyFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HostKeyFingerprint(redacted)")
    }
}

/// Protected enrolled endpoint. The legacy SSH transport uses 10/8 IPv4
/// addresses; other transports require an explicitly different contract.
#[derive(Clone, Eq, PartialEq)]
pub struct PinnedEndpoint {
    node: NodeId,
    address: Ipv4Addr,
    host_key: HostKeyFingerprint,
    ssh_port: NonZeroU16,
}
impl PinnedEndpoint {
    pub fn new(
        node: NodeId,
        address: Ipv4Addr,
        host_key: HostKeyFingerprint,
    ) -> Result<Self, AuthError> {
        if address.octets()[0] != 10 {
            return Err(AuthError::InvalidEndpoint);
        }
        Ok(Self {
            node,
            address,
            host_key,
            ssh_port: NonZeroU16::new(22).unwrap(),
        })
    }
    #[cfg(unix)]
    pub(crate) fn with_ssh_port(mut self, port: NonZeroU16) -> Self {
        self.ssh_port = port;
        self
    }

    pub const fn ssh_port(&self) -> u16 {
        self.ssh_port.get()
    }

    pub fn node(&self) -> &NodeId {
        &self.node
    }
    pub const fn address(&self) -> Ipv4Addr {
        self.address
    }
    pub const fn host_key(&self) -> HostKeyFingerprint {
        self.host_key
    }
}
impl fmt::Debug for PinnedEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinnedEndpoint")
            .field("node", &self.node)
            .finish_non_exhaustive()
    }
}

/// Existing operational boundary of the enrolled endpoint, not a per-tool
/// approval. A restricted Linux relay uses the unprivileged relay runtime,
/// a provider-only endpoint never becomes a generic command executor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NodeClass {
    Managed,
    RestrictedRelay,
    ProviderOnly,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NodeEnrollment {
    /// No verified active usable identity; never insert a secondary grant.
    RegisteredOnly,
    Revoked,
    /// Current attested identity from the trusted canonical enrollment source.
    /// The legacy migration adapter must not convert a previously ineligible
    /// or stale enrollment into Attested without verified owner evidence.
    Attested {
        endpoint: PinnedEndpoint,
        class: NodeClass,
        identity_valid_until: i64,
    },
}

/// Current read-side owner of the enrolled identity. Implementations must
/// fail on stale or untrusted data; never accept node identity from MCP args.
pub trait EnrollmentSnapshot {
    fn resolve(&self, node: &NodeId) -> Result<Option<NodeEnrollment>, AuthError>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NodeIntent {
    OrdinaryExecution,
    ProfiledExecution,
    ProviderRead,
    ProviderExecute,
    DeploymentPreview,
    DeploymentExecute,
}
impl NodeIntent {
    pub const fn required_access(self) -> CoreAccess {
        match self {
            Self::ProviderRead | Self::DeploymentPreview => CoreAccess::Read,
            _ => CoreAccess::Execute,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuntimeBoundary {
    Managed,
    RestrictedRelay,
}
fn permitted_route(class: NodeClass, intent: NodeIntent) -> bool {
    match (class, intent) {
        (NodeClass::Managed, _) => true,
        (NodeClass::RestrictedRelay, NodeIntent::ProfiledExecution) => false,
        (NodeClass::RestrictedRelay, _) => true,
        (NodeClass::ProviderOnly, NodeIntent::ProviderRead | NodeIntent::ProviderExecute) => true,
        (NodeClass::ProviderOnly, _) => false,
    }
}

/// Target resolution for the current call, not yet verified by the transport.
/// Provider/deployment routing is not provider admission: R9/R10 must preserve
/// enrolled relay ceilings and validate the live provider-owned declaration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NodeRoute {
    principal: PrincipalId,
    endpoint: PinnedEndpoint,
    class: NodeClass,
    intent: NodeIntent,
}
impl NodeRoute {
    pub fn endpoint(&self) -> &PinnedEndpoint {
        &self.endpoint
    }
    pub const fn class(&self) -> NodeClass {
        self.class
    }
    pub const fn intent(&self) -> NodeIntent {
        self.intent
    }
    pub const fn principal(&self) -> PrincipalId {
        self.principal
    }
    pub const fn runtime_boundary(&self) -> Option<RuntimeBoundary> {
        match (self.class, self.intent) {
            (NodeClass::Managed, NodeIntent::OrdinaryExecution | NodeIntent::ProfiledExecution) => {
                Some(RuntimeBoundary::Managed)
            }
            (NodeClass::RestrictedRelay, NodeIntent::OrdinaryExecution) => {
                Some(RuntimeBoundary::RestrictedRelay)
            }
            _ => None,
        }
    }

    /// Consume the planned route and check the same enrollment is still
    /// effective immediately before invocation. The observed endpoint comes
    /// from verified SSH transport, never caller JSON. This is endpoint
    /// integrity, not a second human authorization ceremony.
    pub fn authenticate_peer(
        self,
        snapshot: &impl EnrollmentSnapshot,
        principal: AuthorizedPrincipal,
        observed: &ObservedPeer,
        now: i64,
    ) -> Result<AuthenticatedNodeCall, AuthError> {
        let current =
            resolve_node_route(snapshot, principal, self.endpoint.node(), self.intent, now)?;
        if current != self || observed.endpoint != self.endpoint {
            return Err(AuthError::PeerMismatch);
        }
        Ok(AuthenticatedNodeCall { route: self })
    }
}

pub fn resolve_node_route(
    snapshot: &impl EnrollmentSnapshot,
    principal: AuthorizedPrincipal,
    node: &NodeId,
    intent: NodeIntent,
    now: i64,
) -> Result<NodeRoute, AuthError> {
    // The authenticated caller's scope is already checked by authorize_core;
    // ensure the selected route belongs to that current decision.
    if principal.access() != intent.required_access() {
        return Err(AuthError::ScopeDenied);
    }
    let Some(NodeEnrollment::Attested {
        endpoint,
        class,
        identity_valid_until,
    }) = snapshot.resolve(node)?
    else {
        return Err(AuthError::NodeNotEnrolled);
    };
    if endpoint.node() != node {
        return Err(AuthError::PeerMismatch);
    }
    if identity_valid_until <= now {
        return Err(AuthError::NodeIdentityExpired);
    }
    if !permitted_route(class, intent) {
        return Err(AuthError::NodeRouteDenied);
    }
    Ok(NodeRoute {
        principal: principal.id(),
        endpoint,
        class,
        intent,
    })
}

/// Evidence emitted by the trusted SSH adapter only after authenticating
/// the host key and actual endpoint. R4 implements the real handshake.
/// This data type is not deserializable and itself verifies no signature.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservedPeer {
    endpoint: PinnedEndpoint,
}
impl ObservedPeer {
    pub const fn from_verified_transport(endpoint: PinnedEndpoint) -> Self {
        Self { endpoint }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct AuthenticatedNodeCall {
    route: NodeRoute,
}
impl AuthenticatedNodeCall {
    pub fn route(&self) -> &NodeRoute {
        &self.route
    }
    pub fn bind_new_request(&self, request_id: RequestId) -> Result<RequestOwner, AuthError> {
        let kind = RequestKind::for_intent(self.route.intent).ok_or(AuthError::NodeRouteDenied)?;
        Ok(RequestOwner::from_trusted_ledger(
            request_id,
            self.route.principal,
            self.route.endpoint.node.clone(),
            self.route.endpoint.host_key,
            kind,
        ))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestKind {
    OrdinaryExecution,
    ProfiledExecution,
    Deployment,
}
impl RequestKind {
    const fn for_intent(intent: NodeIntent) -> Option<Self> {
        match intent {
            NodeIntent::OrdinaryExecution => Some(Self::OrdinaryExecution),
            NodeIntent::ProfiledExecution => Some(Self::ProfiledExecution),
            NodeIntent::DeploymentExecute => Some(Self::Deployment),
            _ => None,
        }
    }
}

/// Durable ownership identity (the ledger adds the immutable payload digest).
/// Historic receipts bind to node and host key, not mutable network address.
/// Import only from authoritative persisted records, never from an RPC body.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RequestOwner {
    request_id: RequestId,
    principal: PrincipalId,
    node: NodeId,
    host_key: HostKeyFingerprint,
    kind: RequestKind,
}
impl RequestOwner {
    pub const fn from_trusted_ledger(
        request_id: RequestId,
        principal: PrincipalId,
        node: NodeId,
        host_key: HostKeyFingerprint,
        kind: RequestKind,
    ) -> Self {
        Self {
            request_id,
            principal,
            node,
            host_key,
            kind,
        }
    }
    pub const fn request_id(&self) -> RequestId {
        self.request_id
    }
    pub const fn principal(&self) -> PrincipalId {
        self.principal
    }
    pub fn node(&self) -> &NodeId {
        &self.node
    }
    pub const fn host_key(&self) -> HostKeyFingerprint {
        self.host_key
    }
    pub const fn kind(&self) -> RequestKind {
        self.kind
    }

    /// Only the same owner, current authenticated node identity, original
    /// request and matching operation family may result/cancel/reconcile.
    /// This does not authorize replay or reconstruct a missing receipt.
    pub fn verify_followup(
        &self,
        call: &AuthenticatedNodeCall,
        request_id: RequestId,
    ) -> Result<(), AuthError> {
        let route = &call.route;
        if request_id != self.request_id
            || route.principal != self.principal
            || route.endpoint.node() != &self.node
            || route.endpoint.host_key != self.host_key
            || RequestKind::for_intent(route.intent) != Some(self.kind)
        {
            return Err(AuthError::RequestOwnershipMismatch);
        }
        Ok(())
    }
}
