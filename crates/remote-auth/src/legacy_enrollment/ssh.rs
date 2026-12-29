//! Check local installation inputs only. No handshake or peer evidence.
use super::*;
use crate::{AuthorizedPrincipal, NodeRoute, resolve_node_route};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

const MATERIAL_LIMIT: usize = 131_072;

/// Deliberately no Debug or serialization. Keep the installation tree and
/// selected files protected and stationary through OpenSSH's separate opens.
pub struct LegacySshTarget {
    key: fs::File,
    verified_hosts: Vec<u8>,
    user: String,
    hosts: String,
    identity: String,
    algorithms: &'static str,
}

impl LegacySshTarget {
    /// Keep the selected inode open through OpenSSH authentication.
    pub fn identity_descriptor(&self) -> std::os::fd::BorrowedFd<'_> {
        std::os::fd::AsFd::as_fd(&self.key)
    }
    pub fn verified_hosts(&self) -> &[u8] {
        &self.verified_hosts
    }
    pub fn user(&self) -> &str {
        &self.user
    }
    pub fn known_hosts(&self) -> &str {
        &self.hosts
    }
    pub fn identity_file(&self) -> &str {
        &self.identity
    }
    pub fn host_key_algorithms(&self) -> &'static str {
        self.algorithms
    }
}

impl LegacyEnrollmentSource {
    /// Use a fresh snapshot clock and current authority. Recheck the route
    /// and bind the private pin details to that same endpoint and class.
    pub fn ssh_target(
        &self,
        route: &NodeRoute,
        principal: AuthorizedPrincipal,
    ) -> Result<LegacySshTarget, AuthError> {
        let node = route.endpoint().node();
        if route.runtime_boundary().is_none() {
            return Err(AuthError::NodeRouteDenied);
        }
        if resolve_node_route(self, principal, node, route.intent(), self.now_unix_seconds)?
            != *route
        {
            return Err(AuthError::PeerMismatch);
        }
        let config: PinConfig = read_json(&self.pins, self.expected_owner, 0o022, PIN_LIMIT)?;
        let pin = config
            .validate()?
            .and_then(|mut pins| pins.remove(node.as_str()))
            .ok_or(AuthError::NodeNotEnrolled)?;
        let (endpoint, class) = pin.validate_endpoint(node)?;
        if &endpoint != route.endpoint() || class != route.class() {
            return Err(AuthError::PeerMismatch);
        }
        let user = pin
            .remote_user
            .as_str()
            .ok_or(AuthError::InvalidEndpoint)?
            .to_owned();
        let (identity, key) = material(&pin.identity_file, self.expected_owner)?;
        let (hosts, file) = material(&pin.known_hosts, self.expected_owner)?;
        let key_info = key.metadata().map_err(unavailable)?;
        let host_info = file.metadata().map_err(unavailable)?;
        if (key_info.dev(), key_info.ino()) == (host_info.dev(), host_info.ino()) {
            return Err(AuthError::InvalidEndpoint);
        }
        // OpenSSH alone reads the private key. Only its metadata is checked here.

        let bytes = read_bounded(file, MATERIAL_LIMIT)?;
        let algorithms = check_pin(&bytes, &endpoint)?;
        Ok(LegacySshTarget {
            key,
            verified_hosts: bytes,
            user,
            hosts,
            identity,
            algorithms,
        })
    }
}

fn material(value: &serde_json::Value, owner: u32) -> Result<(String, fs::File), AuthError> {
    let name = value.as_str().ok_or(AuthError::InvalidEndpoint)?;
    let path = Path::new(name);
    // OpenSSH expands tokens and parses -o values independently of argv.
    if !name
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
        || !path.is_absolute()
        || fs::canonicalize(path).map_err(unavailable)?.as_os_str() != path.as_os_str()
    {
        return Err(AuthError::InvalidEndpoint);
    }
    let file = protected_file(path, owner, 0o077, MATERIAL_LIMIT)?;
    if file.metadata().map_err(unavailable)?.nlink() != 1 {
        return Err(AuthError::EnrollmentUnavailable);
    }
    Ok((name.to_owned(), file))
}

// Shared files may contain other literal aliases. Reject every pattern,
// marker, hash or list that could silently authorize another matching key.
fn check_pin(bytes: &[u8], endpoint: &PinnedEndpoint) -> Result<&'static str, AuthError> {
    let bad = AuthError::PeerMismatch;
    if bytes
        .iter()
        .any(|b| !matches!(b, b' '..=b'~' | b'\t' | b'\r' | b'\n'))
    {
        return Err(bad);
    }
    let mut selected = None;
    for line in std::str::from_utf8(bytes).map_err(|_| bad)?.lines() {
        if line.contains('\r') {
            return Err(bad);
        }
        let mut fields = line.split_ascii_whitespace();
        let Some(alias) = fields.next() else { continue };
        if alias.starts_with('#') {
            continue;
        }
        if !alias
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(bad);
        }
        if alias != endpoint.node().as_str() {
            continue;
        }
        if selected.is_some() {
            return Err(bad);
        }
        let kind = fields.next().ok_or(bad)?;
        let algorithms = match kind {
            "ssh-ed25519" => "ssh-ed25519",
            "ecdsa-sha2-nistp256" => "ecdsa-sha2-nistp256",
            "ssh-rsa" => "rsa-sha2-512,rsa-sha2-256",
            _ => return Err(bad),
        };
        let blob = STANDARD
            .decode(fields.next().ok_or(bad)?)
            .map_err(|_| bad)?;
        // The wire blob starts with a length-prefixed algorithm name.
        // OpenSSH must still parse the key and prove possession on this session.
        if !blob.starts_with(&(kind.len() as u32).to_be_bytes())
            || !blob[4..].starts_with(kind.as_bytes())
            || blob.len() <= 4 + kind.len()
            || Sha256::digest(&blob).as_slice() != endpoint.host_key().storage_digest().as_bytes()
        {
            return Err(bad);
        }
        selected = Some(algorithms);
    }
    selected.ok_or(bad)
}
