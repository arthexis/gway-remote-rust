//! Canonical identity and pure current credential policy. No credential
//! store, issuance, transport or secret hashing is implemented in this
//! increment. The trusted authentication adapter owns those boundaries.
#![forbid(unsafe_code)]

use std::{collections::BTreeSet, fmt, str::FromStr};

const MAX_LINEAGE: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthError {
    InvalidCredentialId,
    InvalidPrincipalId,
    InvalidScope,
    CredentialRejected,
    ScopeDenied,
    LineageDenied,
    RegistryUnavailable,
    InvalidOperatorBinding,
    InvalidEndpoint,
    EnrollmentUnavailable,
    NodeNotEnrolled,
    NodeIdentityExpired,
    NodeRouteDenied,
    PeerMismatch,
    RequestOwnershipMismatch,
}
impl AuthError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidCredentialId => "invalid_credential_id",
            Self::InvalidPrincipalId => "invalid_principal_id",
            Self::InvalidScope => "invalid_scope",
            Self::CredentialRejected => "credential_rejected",
            Self::ScopeDenied => "scope_denied",
            Self::LineageDenied => "lineage_denied",
            Self::RegistryUnavailable => "registry_unavailable",
            Self::InvalidOperatorBinding => "invalid_operator_binding",
            Self::InvalidEndpoint => "invalid_endpoint",
            Self::EnrollmentUnavailable => "enrollment_unavailable",
            Self::NodeNotEnrolled => "node_not_enrolled",
            Self::NodeIdentityExpired => "node_identity_expired",
            Self::NodeRouteDenied => "node_route_denied",
            Self::PeerMismatch => "peer_mismatch",
            Self::RequestOwnershipMismatch => "request_ownership_mismatch",
        }
    }
}
impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for AuthError {}

fn parse_id(value: &str, error: AuthError) -> Result<[u8; 12], AuthError> {
    if value.len() != 24 {
        return Err(error);
    }
    fn nibble(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        }
    }
    let mut out = [0; 12];
    for (index, pair) in value.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        out[index] = (nibble(pair[0]).ok_or(error)? << 4) | nibble(pair[1]).ok_or(error)?;
    }
    Ok(out)
}

macro_rules! identity {
    ($name:ident, $invalid:ident) => {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name([u8; 12]);
        impl FromStr for $name {
            type Err = AuthError;
            fn from_str(value: &str) -> Result<Self, Self::Err> {
                parse_id(value, AuthError::$invalid).map(Self)
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                for byte in self.0 {
                    write!(f, "{byte:02x}")?;
                }
                Ok(())
            }
        }
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "(redacted)"))
            }
        }
    };
}
identity!(CredentialId, InvalidCredentialId);
identity!(PrincipalId, InvalidPrincipalId);

/// Core access is deliberately binary: an operator may read and execute.
/// Observer and historical read credentials must not be promoted by a read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoreAccess {
    Read,
    Execute,
}

/// Exact stored legacy scope vocabulary, distinct from an authorized operation.
/// The old combined spelling normalizes to Execute, with the same effective grant.
/// Dedicated service credentials never grant general remote execution or reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CredentialScope {
    Read,
    Execute,
    Observer,
    LcdSound,
    FeedPublish,
    RequestPublish,
    FeedRespond,
    HealthProbe,
}
impl FromStr for CredentialScope {
    type Err = AuthError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Ok(match value {
            "gway:read" => Self::Read,
            "gway:execute" | "gway:execute gway:read" => Self::Execute,
            "gway:observer" => Self::Observer,
            "gway:lcd-sound" => Self::LcdSound,
            "gway:feed-publish" => Self::FeedPublish,
            "gway:request-publish" => Self::RequestPublish,
            "gway:feed-respond" => Self::FeedRespond,
            "gway:health-probe" => Self::HealthProbe,
            _ => return Err(AuthError::InvalidScope),
        })
    }
}
impl CredentialScope {
    pub const fn permits_core(self, access: CoreAccess) -> bool {
        matches!(
            (self, access),
            (Self::Execute, _) | (Self::Read | Self::Observer, CoreAccess::Read)
        )
    }
    fn permits_child(self, child: Self) -> bool {
        // Observers cannot delegate. No dedicated service scope can become a
        // core operator, and a read-only ancestor cannot grant Execute.
        self != Self::Observer
            && child != Self::Observer
            && (self == child || self == Self::Execute && child == Self::Read)
    }
}

/// Trusted store record, not a deserializable public request. Times are
/// absolute Unix seconds UTC; expiry is exclusive.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CredentialRecord {
    pub id: CredentialId,
    pub scope: CredentialScope,
    pub expires_at: i64,
    pub revoked: bool,
    pub parent: Option<CredentialId>,
}
impl CredentialRecord {
    fn current(self, now: i64) -> bool {
        !self.revoked && self.expires_at > now
    }
}

/// Implemented only by a trusted authentication adapter using one consistent,
/// current, read-only registry snapshot. authenticate_leaf must perform actual
/// credential syntax and constant-time secret verification against that
/// snapshot, never take a caller-provided principal or ID as proof; the pure
/// policy does not implement hashing or establish snapshot trust. Do not
/// implement this trait over supplied MCP arguments. The adapter must also
/// validate the root-to-singleton-operator mapping before returning it.
pub trait CredentialSnapshot {
    fn authenticate_leaf(&self, presented: &str) -> Result<CredentialId, AuthError>;
    fn record(&self, id: CredentialId) -> Result<Option<CredentialRecord>, AuthError>;
    fn operator_binding(&self, root: CredentialId) -> Result<Option<PrincipalId>, AuthError>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrincipalOrigin {
    EnrolledOperator,
    HistoricalRoot,
}

/// Safe to use only for the current authenticated call, not a reusable
/// bearer, a second approval, or a perpetual execution capability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuthorizedPrincipal {
    id: PrincipalId,
    origin: PrincipalOrigin,
    access: CoreAccess,
}
impl AuthorizedPrincipal {
    pub const fn id(self) -> PrincipalId {
        self.id
    }
    pub const fn origin(self) -> PrincipalOrigin {
        self.origin
    }
    pub const fn access(self) -> CoreAccess {
        self.access
    }
}

/// Authenticate once using the trusted adapter; check the same authority's
/// current lineage and effective access. No per-operation approval, profile
/// enablement, fallback promotion, or node/app-specific exceptions.
pub fn authorize_core(
    snapshot: &impl CredentialSnapshot,
    presented: &str,
    access: CoreAccess,
    now: i64,
) -> Result<AuthorizedPrincipal, AuthError> {
    let id = snapshot.authenticate_leaf(presented)?;
    let leaf = snapshot.record(id)?.ok_or(AuthError::CredentialRejected)?;
    if leaf.id != id || !leaf.current(now) {
        return Err(AuthError::CredentialRejected);
    }
    if !leaf.scope.permits_core(access) {
        return Err(AuthError::ScopeDenied);
    }
    let mut visited = BTreeSet::new();
    let mut child = leaf;
    loop {
        if visited.len() >= MAX_LINEAGE || !visited.insert(child.id) {
            return Err(AuthError::LineageDenied);
        }
        let Some(parent_id) = child.parent else {
            break;
        };
        let parent = snapshot
            .record(parent_id)?
            .ok_or(AuthError::LineageDenied)?;
        if parent.id != parent_id
            || !parent.current(now)
            || !parent.scope.permits_child(child.scope)
            || !parent.scope.permits_child(leaf.scope)
        {
            return Err(AuthError::LineageDenied);
        }
        child = parent;
    }

    let (principal, origin) = match snapshot.operator_binding(child.id)? {
        Some(principal) if child.scope == CredentialScope::Execute => {
            (principal, PrincipalOrigin::EnrolledOperator)
        }
        Some(_) => return Err(AuthError::InvalidOperatorBinding),
        // Preserve legacy receipt ownership by mapping the old stable root
        // bytes, not the presented/rotated leaf key. Do not enroll it anew.
        None => (PrincipalId(child.id.0), PrincipalOrigin::HistoricalRoot),
    };
    Ok(AuthorizedPrincipal {
        id: principal,
        origin,
        access,
    })
}

#[cfg(unix)]
mod legacy_registry;
#[cfg(unix)]
pub use legacy_registry::authorize_legacy_bearer;

mod node_authority;
pub use node_authority::{
    AuthenticatedNodeCall, EnrollmentSnapshot, HostKeyFingerprint, NodeClass, NodeEnrollment,
    NodeIntent, NodeRoute, ObservedPeer, PinnedEndpoint, RequestKind, RequestOwner,
    RuntimeBoundary, resolve_node_route,
};

#[cfg(unix)]
mod legacy_enrollment;
#[cfg(unix)]
pub use legacy_enrollment::{LegacyEnrollmentSource, LegacySshTarget};
