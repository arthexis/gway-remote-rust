//! Thin deployment invocation for a node-local Ansibler launcher.
//!
//! This module defines no coordinator, execution state machine, authorization
//! decision, plan or lifecycle receipt. The routed envelope is transport-only;
//! after endpoint authentication it projects to the same local request as CLI.
use crate::legacy::decode_object;
use crate::{CommitSha, NodeId, ProtocolError, RequestId, Sha256Digest};
use serde_json::{Map, Value, json};
use std::{fmt, str::FromStr};

pub const DEPLOYMENT_SCHEMA_VERSION: u64 = 1;
pub const MAX_DEPLOYMENT_REQUEST_BYTES: usize = 4096;

/// A GitHub repository coordinate, not a URL, filesystem path or permission.
/// GitHub coordinates compare case insensitively; canonicalize once.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RepositoryId(String);

impl RepositoryId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for RepositoryId {
    type Err = ProtocolError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (owner, repo) = value.split_once('/').ok_or(ProtocolError::InvalidFields)?;
        let owner_edge = |b: u8| b.is_ascii_alphanumeric();
        if owner.is_empty()
            || owner.len() > 39
            || !owner_edge(owner.as_bytes()[0])
            || !owner_edge(owner.as_bytes()[owner.len() - 1])
            || owner.contains("--")
            || !owner.bytes().all(|b| owner_edge(b) || b == b'-')
            || repo.is_empty()
            || repo.len() > 100
            || matches!(repo, "." | "..")
            || repo.to_ascii_lowercase().ends_with(".git")
            || !repo
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(ProtocolError::InvalidFields);
        }
        Ok(Self(value.to_ascii_lowercase()))
    }
}

impl fmt::Display for RepositoryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeployRevision {
    /// Resolve once on the node using its existing GitHub access; bind the exact
    /// resulting commit to the local Ansibler receipt before mutation.
    Main,
    Exact(CommitSha),
}

impl FromStr for DeployRevision {
    type Err = ProtocolError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value == "main" {
            Ok(Self::Main)
        } else {
            value.parse().map(Self::Exact)
        }
    }
}

impl fmt::Display for DeployRevision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Main => f.write_str("main"),
            Self::Exact(sha) => fmt::Display::fmt(sha, f),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeployOperation {
    Plan {
        repository: RepositoryId,
        revision: DeployRevision,
    },
    Apply {
        repository: RepositoryId,
        revision: DeployRevision,
    },
    /// The request ID identifies the existing local receipt; never dispatch.
    Status,
    /// New explicit operation, bound to an existing receipt rather than a
    /// caller-supplied path, revision or recovery command.
    Recover {
        receipt_request_id: RequestId,
    },
    Rollback {
        receipt_request_id: RequestId,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalDeployRequest {
    request_id: RequestId,
    operation: DeployOperation,
}

impl LocalDeployRequest {
    pub const fn request_id(&self) -> RequestId {
        self.request_id
    }
    pub fn operation(&self) -> &DeployOperation {
        &self.operation
    }
    /// Pure validation only. OS/backend permissions remain effective.
    pub fn decode(raw: &[u8]) -> Result<Self, ProtocolError> {
        parse_fields(decode_object(raw, MAX_DEPLOYMENT_REQUEST_BYTES)?)
    }
    fn to_fields(&self) -> Map<String, Value> {
        let mut fields = json!({"schema_version": DEPLOYMENT_SCHEMA_VERSION,
                                "request_id": self.request_id})
        .as_object()
        .cloned()
        .expect("fixed object");
        let operation = match &self.operation {
            DeployOperation::Plan {
                repository,
                revision,
            }
            | DeployOperation::Apply {
                repository,
                revision,
            } => {
                fields.insert("repository".into(), json!(repository.as_str()));
                fields.insert("revision".into(), json!(revision.to_string()));
                if matches!(&self.operation, DeployOperation::Plan { .. }) {
                    "plan"
                } else {
                    "apply"
                }
            }
            DeployOperation::Status => "status",
            DeployOperation::Recover { receipt_request_id }
            | DeployOperation::Rollback { receipt_request_id } => {
                fields.insert("receipt_request_id".into(), json!(receipt_request_id));
                if matches!(&self.operation, DeployOperation::Recover { .. }) {
                    "recover"
                } else {
                    "rollback"
                }
            }
        };
        fields.insert("operation".into(), json!(operation));
        fields
    }
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        serde_json::to_vec(&self.to_fields()).map_err(|_| ProtocolError::InvalidJson)
    }
}

fn string<'a>(fields: &'a Map<String, Value>, key: &str) -> Result<&'a str, ProtocolError> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .ok_or(ProtocolError::InvalidFields)
}

fn parse_fields(fields: Map<String, Value>) -> Result<LocalDeployRequest, ProtocolError> {
    if fields.get("schema_version").and_then(Value::as_u64) != Some(DEPLOYMENT_SCHEMA_VERSION) {
        return Err(ProtocolError::InvalidFields);
    }
    let operation = string(&fields, "operation")?;
    let request_id: RequestId = string(&fields, "request_id")?.parse()?;
    let common = ["schema_version", "operation", "request_id"];
    let specific: &[&str] = match operation {
        "plan" | "apply" => &["repository", "revision"],
        "status" => &[],
        "recover" | "rollback" => &["receipt_request_id"],
        _ => return Err(ProtocolError::UnsupportedOperation),
    };
    if fields.len() != common.len() + specific.len()
        || common
            .iter()
            .chain(specific)
            .any(|field| !fields.contains_key(*field))
    {
        return Err(ProtocolError::InvalidFields);
    }
    let operation = match operation {
        "plan" | "apply" => {
            let repository = string(&fields, "repository")?.parse()?;
            let revision = string(&fields, "revision")?.parse()?;
            if operation == "plan" {
                DeployOperation::Plan {
                    repository,
                    revision,
                }
            } else {
                DeployOperation::Apply {
                    repository,
                    revision,
                }
            }
        }
        "status" => DeployOperation::Status,
        "recover" | "rollback" => {
            let receipt_request_id = string(&fields, "receipt_request_id")?.parse()?;
            if request_id == receipt_request_id {
                return Err(ProtocolError::InvalidFields);
            }
            if operation == "recover" {
                DeployOperation::Recover { receipt_request_id }
            } else {
                DeployOperation::Rollback { receipt_request_id }
            }
        }
        _ => return Err(ProtocolError::UnsupportedOperation),
    };
    Ok(LocalDeployRequest {
        request_id,
        operation,
    })
}

/// Only a remote transport envelope carries a destination node. There is no
/// authority reference or transport credential in the local invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutedDeployRequest {
    node: NodeId,
    local: LocalDeployRequest,
}

impl RoutedDeployRequest {
    pub fn decode(raw: &[u8]) -> Result<Self, ProtocolError> {
        let mut fields = decode_object(raw, MAX_DEPLOYMENT_REQUEST_BYTES)?;
        let node = string(&fields, "node")?.parse()?;
        fields.remove("node");
        Ok(Self {
            node,
            local: parse_fields(fields)?,
        })
    }
    pub fn node(&self) -> &NodeId {
        &self.node
    }
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        let mut fields = self.local.to_fields();
        fields.insert("node".into(), json!(self.node));
        serde_json::to_vec(&fields).map_err(|_| ProtocolError::InvalidJson)
    }
    /// Call only after the transport authenticated the peer and operator.
    /// Equality with independently observed node identity prevents an envelope
    /// being reused on another node; it does not establish authorization.
    pub fn into_local(self, observed_node: &NodeId) -> Result<LocalDeployRequest, ProtocolError> {
        if &self.node != observed_node {
            return Err(ProtocolError::InvalidNodeId);
        }
        Ok(self.local)
    }
}

/// A reference to the existing node-local Ansibler receipt. No duplicated
/// lifecycle state, authorization source, or filesystem path. An optional
/// digest identifies the terminal receipt bytes when independently observed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeployReceiptRef {
    pub request_id: RequestId,
    pub terminal_sha256: Option<Sha256Digest>,
}

impl DeployReceiptRef {
    pub fn matches(&self, request: &LocalDeployRequest) -> bool {
        self.request_id == request.request_id()
    }
}
