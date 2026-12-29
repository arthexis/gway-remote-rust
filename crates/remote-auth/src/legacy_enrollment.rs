//! Migration adapter for the existing owner-published inventory and pin
//! configuration. Read only. The private files are installation inputs, not
//! RPC arguments or a second grant system. Real SSH host-key verification is
//! still required in R4.
use crate::{
    AuthError, EnrollmentSnapshot, HostKeyFingerprint, NodeClass, NodeEnrollment, PinnedEndpoint,
};
use remote_protocol::NodeId;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    net::Ipv4Addr,
    num::NonZeroU16,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

mod ssh;
pub use ssh::LegacySshTarget;

const PIN_LIMIT: usize = 4_096;
const INVENTORY_LIMIT: usize = 131_072;
const MAX_AGE_SECONDS: i64 = 120;
const MAX_CLOCK_SKEW_SECONDS: i64 = 60;
const LEGACY_RELAY_ONLY: &str = "ocpp-abb-1";

/// Re-read protected legacy inputs on each resolve, including the immediate
/// pre-dispatch recheck. The installation supplies paths, owner (root on
/// Watchtower), and current Unix UTC clock; never expose these as tool args.
pub struct LegacyEnrollmentSource {
    inventory: PathBuf,
    pins: PathBuf,
    expected_owner: u32,
    now_unix_seconds: i64,
    pilot: Option<(NodeId, NonZeroU16)>,
}
impl LegacyEnrollmentSource {
    pub fn new(
        inventory: PathBuf,
        pins: PathBuf,
        expected_owner: u32,
        now_unix_seconds: i64,
    ) -> Self {
        Self {
            inventory,
            pins,
            expected_owner,
            now_unix_seconds,
            pilot: None,
        }
    }

    /// Opt into one separately enrolled pilot endpoint. The protected
    /// installation supplies the pilot ID, nondefault port and dedicated
    /// pin file. The ordinary legacy source stays on port 22.
    pub fn new_pilot(
        inventory: PathBuf,
        pins: PathBuf,
        expected_owner: u32,
        now_unix_seconds: i64,
        node: NodeId,
        port: NonZeroU16,
    ) -> Result<Self, AuthError> {
        if port.get() == 22 || !managed_name(&node) {
            return Err(AuthError::InvalidEndpoint);
        }
        let mut source = Self::new(inventory, pins, expected_owner, now_unix_seconds);
        source.pilot = Some((node, port));
        Ok(source)
    }

    fn endpoint(
        &self,
        pin: &PinEntry,
        node: &NodeId,
    ) -> Result<(PinnedEndpoint, NodeClass), AuthError> {
        let (endpoint, class) = pin.validate_endpoint(node)?;
        if let Some((pilot, port)) = &self.pilot {
            if pilot != node || class != NodeClass::Managed {
                return Err(AuthError::PeerMismatch);
            }
            return Ok((endpoint.with_ssh_port(*port), class));
        }
        Ok((endpoint, class))
    }

    fn load_pins(&self) -> Result<Option<PinMap>, AuthError> {
        let config: PinConfig = read_json(&self.pins, self.expected_owner, 0o022, PIN_LIMIT)?;
        let pins = config.validate()?;
        if let (Some((pilot, _)), Some(pins)) = (&self.pilot, &pins)
            && (pins.len() != 1 || !pins.contains_key(pilot.as_str()))
        {
            return Err(AuthError::EnrollmentUnavailable);
        }
        Ok(pins)
    }
}
impl EnrollmentSnapshot for LegacyEnrollmentSource {
    fn resolve(&self, node: &NodeId) -> Result<Option<NodeEnrollment>, AuthError> {
        if self.pilot.as_ref().is_some_and(|(pilot, _)| pilot != node) {
            return Ok(None);
        }
        let inventory: Inventory =
            read_json(&self.inventory, self.expected_owner, 0o027, INVENTORY_LIMIT)?;
        let valid_until = inventory.valid_until(self.now_unix_seconds)?;
        let entries = inventory.validate_nodes()?;
        let Some(pins) = self.load_pins()? else {
            // Legacy installation explicitly disabled. Do not create a
            // separate enablement flag in Rust or silently promote it.
            return Ok(entries
                .contains_key(node)
                .then_some(NodeEnrollment::RegisteredOnly));
        };
        let Some(row) = entries.get(node) else {
            return Ok(None);
        };
        if !row.identity_verified || !row.execute_eligible {
            return Ok(Some(NodeEnrollment::RegisteredOnly));
        }
        let Some(pin) = pins.get(node.as_str()) else {
            return Ok(Some(NodeEnrollment::RegisteredOnly));
        };
        let (endpoint, class) = self.endpoint(pin, node)?;
        if endpoint.address() != row.address {
            return Err(AuthError::PeerMismatch);
        }
        Ok(Some(NodeEnrollment::Attested {
            endpoint,
            class,
            identity_valid_until: valid_until,
        }))
    }
}

fn unavailable<T>(_: T) -> AuthError {
    AuthError::EnrollmentUnavailable
}

fn read_json<T: serde::de::DeserializeOwned>(
    path: &Path,
    owner: u32,
    forbidden_mode: u32,
    limit: usize,
) -> Result<T, AuthError> {
    let file = protected_file(path, owner, forbidden_mode, limit)?;
    let bytes = read_bounded(file, limit)?;
    // Derived DTOs reject duplicated relevant fields. Unrelated operational
    // metadata is not an authority source and is deliberately ignored.
    serde_json::from_slice(&bytes).map_err(unavailable)
}

fn protected_file(
    path: &Path,
    owner: u32,
    forbidden_mode: u32,
    limit: usize,
) -> Result<fs::File, AuthError> {
    if !path.is_absolute() {
        return Err(AuthError::EnrollmentUnavailable);
    }
    let parent = path.parent().ok_or(AuthError::EnrollmentUnavailable)?;
    let directory = fs::symlink_metadata(parent).map_err(unavailable)?;
    if !directory.is_dir()
        || (directory.uid() != owner && directory.uid() != 0)
        || directory.mode() & 0o022 != 0
    {
        return Err(AuthError::EnrollmentUnavailable);
    }
    // Check the actual open descriptor, not just a prior stat. NOFOLLOW
    // rejects a substituted symlink; NONBLOCK avoids hanging on a FIFO.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .map_err(unavailable)?;
    let info = file.metadata().map_err(unavailable)?;
    if !info.is_file()
        || info.uid() != owner
        || info.mode() & forbidden_mode != 0
        || info.len() < 2
        || info.len() > limit as u64
    {
        return Err(AuthError::EnrollmentUnavailable);
    }
    Ok(file)
}

fn read_bounded(file: fs::File, limit: usize) -> Result<Vec<u8>, AuthError> {
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(unavailable)?;
    if bytes.len() > limit {
        return Err(AuthError::EnrollmentUnavailable);
    }
    Ok(bytes)
}

#[derive(Deserialize)]
struct Inventory {
    schema: u32,
    source: String,
    generated_at: String,
    nodes: Vec<InventoryRow>,
}
#[derive(Deserialize)]
struct InventoryRow {
    node: String,
    registered: bool,
    registration_state: String,
    identity_verified: bool,
    address: Ipv4Addr,
    reachable: String,
    observed_at: Option<String>,
    execute_eligible: bool,
    execute_available: bool,
}
impl Inventory {
    fn valid_until(&self, now: i64) -> Result<i64, AuthError> {
        if self.schema != 1 || self.source != "watchtower-enrollment-ledger" {
            return Err(AuthError::EnrollmentUnavailable);
        }
        let stamp = OffsetDateTime::parse(&self.generated_at, &Rfc3339)
            .map_err(unavailable)?
            .unix_timestamp();
        if stamp.saturating_sub(now) > MAX_CLOCK_SKEW_SECONDS
            || now.saturating_sub(stamp) > MAX_AGE_SECONDS
        {
            return Err(AuthError::EnrollmentUnavailable);
        }
        // Legacy projection accepts age exactly 120 seconds, R2c expiry
        // is exclusive. The serving clock is in whole Unix seconds.
        Ok(stamp.saturating_add(MAX_AGE_SECONDS + 1))
    }
    fn validate_nodes(self) -> Result<BTreeMap<NodeId, InventoryRow>, AuthError> {
        if self.nodes.len() > 1_000 {
            return Err(AuthError::EnrollmentUnavailable);
        }
        let mut entries = BTreeMap::new();
        for row in self.nodes {
            let node: NodeId = row.node.parse().map_err(unavailable)?;
            if !legacy_device_name(&node)
                || !row.registered
                || row.registration_state != "active"
                || row.execute_available
                || (row.execute_eligible && !row.identity_verified)
                || !matches!(
                    (row.reachable.as_str(), &row.observed_at),
                    ("unknown", None) | ("reachable", Some(_))
                )
                || entries.insert(node, row).is_some()
            {
                return Err(AuthError::EnrollmentUnavailable);
            }
        }
        Ok(entries)
    }
}

fn managed_name(node: &NodeId) -> bool {
    node.as_str()
        .strip_prefix("gway-")
        .is_some_and(|suffix| suffix.len() >= 3 && suffix.bytes().all(|byte| byte.is_ascii_digit()))
}
fn legacy_device_name(node: &NodeId) -> bool {
    let name = node.as_str();
    // The legacy DEVICE pattern accepts managed names and alpha-starting,
    // nonempty hyphenated segments. The shared NodeId already bounds bytes.
    managed_name(node)
        || (name.as_bytes()[0].is_ascii_lowercase() && name.contains('-') && !name.contains("--"))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PinConfig {
    Multiple(MultiplePins),
    Single(SinglePin),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MultiplePins {
    enabled: bool,
    nodes: Vec<PinEntry>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SinglePin {
    enabled: bool,
    node: String,
    address: serde_json::Value,
    ssh_host_alias: String,
    known_hosts: serde_json::Value,
    identity_file: serde_json::Value,
    host_key_sha256: serde_json::Value,
    remote_user: serde_json::Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PinEntry {
    node: String,
    address: serde_json::Value,
    ssh_host_alias: String,
    known_hosts: serde_json::Value,
    identity_file: serde_json::Value,
    host_key_sha256: serde_json::Value,
    remote_user: serde_json::Value,
    #[serde(default, deserialize_with = "present_bool")]
    windows_providers: Option<bool>,
}
fn present_bool<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<bool>, D::Error> {
    bool::deserialize(deserializer).map(Some)
}
type PinMap = BTreeMap<String, PinEntry>;
impl PinConfig {
    fn validate(self) -> Result<Option<PinMap>, AuthError> {
        let (enabled, entries) = match self {
            Self::Multiple(value) => (value.enabled, value.nodes),
            Self::Single(value) => (
                value.enabled,
                vec![PinEntry {
                    node: value.node,
                    address: value.address,
                    ssh_host_alias: value.ssh_host_alias,
                    known_hosts: value.known_hosts,
                    identity_file: value.identity_file,
                    host_key_sha256: value.host_key_sha256,
                    remote_user: value.remote_user,
                    windows_providers: None,
                }],
            ),
        };
        if !enabled {
            return Ok(None);
        }
        if !(1..=32).contains(&entries.len()) {
            return Err(AuthError::EnrollmentUnavailable);
        }
        // Structural errors, duplicate node names and conflicting aliases
        // invalidate the shared configuration, as in the legacy reader.
        // A malformed endpoint detail belongs only to its selected node.
        let mut pins = BTreeMap::new();
        for entry in entries {
            if entry.ssh_host_alias != entry.node
                || entry.windows_providers == Some(false)
                || pins.insert(entry.node.clone(), entry).is_some()
            {
                return Err(AuthError::EnrollmentUnavailable);
            }
        }
        Ok(Some(pins))
    }
}

impl PinEntry {
    fn validate_endpoint(&self, node: &NodeId) -> Result<(PinnedEndpoint, NodeClass), AuthError> {
        let class = match self.windows_providers {
            Some(true)
                if legacy_device_name(node)
                    && node.as_str().len() <= 15
                    && node.as_str() != LEGACY_RELAY_ONLY
                    && !node.as_str().strip_prefix("gway-").is_some_and(|s| {
                        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
                    }) =>
            {
                NodeClass::ProviderOnly
            }
            None if node.as_str() == LEGACY_RELAY_ONLY => NodeClass::RestrictedRelay,
            None if managed_name(node) => NodeClass::Managed,
            _ => return Err(AuthError::EnrollmentUnavailable),
        };
        let text = |value: &serde_json::Value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or(AuthError::EnrollmentUnavailable)
        };
        let user_text = text(&self.remote_user)?;
        let user = user_text.as_bytes();
        if !Path::new(&text(&self.known_hosts)?).is_absolute()
            || !Path::new(&text(&self.identity_file)?).is_absolute()
            || user.is_empty()
            || user.len() > 32
            || !(user[0].is_ascii_lowercase() || user[0] == b'_')
            || !user
                .iter()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
        {
            return Err(AuthError::EnrollmentUnavailable);
        }
        // Pin files themselves and remote account proof are R4's
        // authenticated transport responsibility. No key material read.
        let fingerprint: HostKeyFingerprint =
            text(&self.host_key_sha256)?.parse().map_err(unavailable)?;
        let address: Ipv4Addr = text(&self.address)?.parse().map_err(unavailable)?;
        let endpoint = PinnedEndpoint::new(node.clone(), address, fingerprint)?;
        Ok((endpoint, class))
    }
}
