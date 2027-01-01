//! Read-only eligibility for the proposed Rust remote-only recipe.
//! No enrollment issuance, credential handling, network, or installation.
use crate::{CommitSha, NodeId, Sha256Digest};
use serde::{Deserialize, Serialize};

pub const MAX_BOOTSTRAP_MANIFEST_BYTES: usize = 4096;
pub const RUST_REMOTE_ONLY_RECIPE: &str = "remote-only-rust-v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BootstrapArchitecture {
    X86_64,
    Aarch64,
}

// One independently reviewed, platform-specific release. It intentionally
// omits URLs, arguments, shell commands, credentials and mutation policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootstrapManifest {
    schema_version: u32,
    profile: String,
    implementation: String,
    recipe: String,
    platform: String,
    architecture: BootstrapArchitecture,
    revision: CommitSha,
    package_sha256: Sha256Digest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootstrapRefusal {
    InvalidManifest,
    UnsupportedRecipe,
    UnknownConnectivity,
    EnrollmentMismatch,
    ArchitectureMismatch,
    ArtifactMismatch,
    IsolationUnverified,
    RecoveryUnverified,
}

impl BootstrapManifest {
    pub fn decode(raw: &[u8]) -> Result<Self, BootstrapRefusal> {
        if raw.is_empty() || raw.len() > MAX_BOOTSTRAP_MANIFEST_BYTES {
            return Err(BootstrapRefusal::InvalidManifest);
        }
        let manifest: Self =
            serde_json::from_slice(raw).map_err(|_| BootstrapRefusal::InvalidManifest)?;
        if manifest.schema_version != 1
            || manifest.profile != "remote-only"
            || manifest.implementation != "rust"
            || manifest.recipe != RUST_REMOTE_ONLY_RECIPE
            || manifest.platform != "linux"
        {
            return Err(BootstrapRefusal::UnsupportedRecipe);
        }
        Ok(manifest)
    }

    pub const fn revision(&self) -> CommitSha {
        self.revision
    }

    pub const fn package_sha256(&self) -> Sha256Digest {
        self.package_sha256
    }
}

// These are observations supplied by a trusted external laboratory
// controller. They are not requests, are not deserializable from a caller,
// and cannot authorize a new session or prove enrollment by themselves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootstrapObservation {
    pub node: NodeId,
    pub enrollment_fingerprint: Sha256Digest,
    pub existing_connectivity_verified: bool,
    pub architecture: BootstrapArchitecture,
    pub revision: CommitSha,
    pub package_sha256: Sha256Digest,
    pub existing_receiver_preserved: bool,
    pub separate_installation_verified: bool,
    pub recovery_verified: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootstrapTarget {
    pub node: NodeId,
    pub enrollment_fingerprint: Sha256Digest,
}

/// Successful qualification is deliberately not a deployment/issuance
/// permission. A future adapter must re-establish current enrollment and
/// owner-authorized custody; no production path consumes this type yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoteOnlyLabQualification {
    revision: CommitSha,
    package_sha256: Sha256Digest,
    architecture: BootstrapArchitecture,
}

impl RemoteOnlyLabQualification {
    pub const fn revision(&self) -> CommitSha {
        self.revision
    }
}

/// Check a fixed remote-only plan against independently observed test facts.
/// Missing or mismatched evidence refuses without producing a plan or URL.
pub fn qualify_remote_only(
    manifest: &BootstrapManifest,
    target: &BootstrapTarget,
    observed: &BootstrapObservation,
) -> Result<RemoteOnlyLabQualification, BootstrapRefusal> {
    if !observed.existing_connectivity_verified {
        return Err(BootstrapRefusal::UnknownConnectivity);
    }
    if observed.node != target.node
        || observed.enrollment_fingerprint != target.enrollment_fingerprint
    {
        return Err(BootstrapRefusal::EnrollmentMismatch);
    }
    if observed.architecture != manifest.architecture {
        return Err(BootstrapRefusal::ArchitectureMismatch);
    }
    if observed.revision != manifest.revision || observed.package_sha256 != manifest.package_sha256
    {
        return Err(BootstrapRefusal::ArtifactMismatch);
    }
    if !observed.existing_receiver_preserved || !observed.separate_installation_verified {
        return Err(BootstrapRefusal::IsolationUnverified);
    }
    if !observed.recovery_verified {
        return Err(BootstrapRefusal::RecoveryUnverified);
    }
    Ok(RemoteOnlyLabQualification {
        revision: manifest.revision,
        package_sha256: manifest.package_sha256,
        architecture: manifest.architecture,
    })
}
