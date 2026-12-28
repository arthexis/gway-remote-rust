//! Strict, pure legacy codec for execution and observation operations.
//!
//! In this increment, unsupported operations are rejected before dispatch.
//! This parser does not execute, authenticate, reserve capacity, or select a
//! receiver. In particular, node IDs and syntactic profile bindings do not
//! establish authorization.
use crate::{
    ExecutionProfile, LEGACY_MAX_REQUEST_BYTES, NodeId, ProfileBinding, ProfileWireVersion,
    ProtocolError, RequestId,
};
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use std::fmt;

pub const MAX_COMMAND_BYTES: usize = 4096;
/// Maximum output offset accepted by the legacy worker.
pub const MAX_LEGACY_CURSOR: u64 = 1_048_576;

/// Valid UTF-8 shell text. Preserve exact bytes; no shell interpretation.
#[derive(Clone, PartialEq, Eq)]
pub struct ShellCommand(String);

impl ShellCommand {
    pub fn new(command: String) -> Result<Self, ProtocolError> {
        // Python str.strip also treats U+001C..U+001F as whitespace.
        let blank = command
            .chars()
            .all(|c| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c));
        if blank || command.contains('\0') || command.len() > MAX_COMMAND_BYTES {
            return Err(ProtocolError::InvalidCommand);
        }
        Ok(Self(command))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

// Command text can contain sensitive data. Avoid printing it in Debug.
impl fmt::Debug for ShellCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShellCommand")
            .field("bytes", &self.0.len())
            .finish_non_exhaustive()
    }
}

/// A nonnegative internal node output offset. Not the public cursor token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LegacyCursor(u64);

impl LegacyCursor {
    pub const fn new(value: u64) -> Result<Self, ProtocolError> {
        if value > MAX_LEGACY_CURSOR {
            return Err(ProtocolError::InvalidCursor);
        }
        Ok(Self(value))
    }
    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LegacyOperation {
    Submit {
        command: ShellCommand,
    },
    Result {
        cursor: LegacyCursor,
    },
    Cancel,
    Limits,
    RuntimeProfiles,
    SubmitProfile {
        command: ShellCommand,
        binding: ProfileBinding,
    },
    ResultProfile {
        cursor: LegacyCursor,
        binding: ProfileBinding,
    },
    CancelProfile {
        binding: ProfileBinding,
    },
}

impl LegacyOperation {
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Submit { .. } => "submit",
            Self::Result { .. } => "result",
            Self::Cancel => "cancel",
            Self::Limits => "limits",
            Self::RuntimeProfiles => "runtime_profiles",
            Self::SubmitProfile { .. } => "submit_profile",
            Self::ResultProfile { .. } => "result_profile",
            Self::CancelProfile { .. } => "cancel_profile",
        }
    }
    pub(crate) fn binding(&self) -> Option<ProfileBinding> {
        match *self {
            Self::SubmitProfile { binding, .. }
            | Self::ResultProfile { binding, .. }
            | Self::CancelProfile { binding } => Some(binding),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyRequest {
    node: NodeId,
    request_id: RequestId,
    operation: LegacyOperation,
}

impl LegacyRequest {
    pub const fn new(node: NodeId, request_id: RequestId, operation: LegacyOperation) -> Self {
        Self {
            node,
            request_id,
            operation,
        }
    }
    pub fn node(&self) -> &NodeId {
        &self.node
    }
    pub const fn request_id(&self) -> RequestId {
        self.request_id
    }
    pub fn operation(&self) -> &LegacyOperation {
        &self.operation
    }

    /// Parse a complete frame. Unknown keys and duplicate top-level keys
    /// are rejected. The initially supported operations have scalar fields.
    pub fn decode(raw: &[u8]) -> Result<Self, ProtocolError> {
        let fields = decode_object(raw, LEGACY_MAX_REQUEST_BYTES)?;
        let op = fields
            .get("operation")
            .and_then(Value::as_str)
            .ok_or(ProtocolError::InvalidOperation)?;
        let specific: &[&str] = match op {
            "submit" => &["command"],
            "result" => &["cursor"],
            "cancel" | "limits" | "runtime_profiles" => &[],
            "submit_profile" => &["command", "profile", "runtime_seconds", "profile_version"],
            "result_profile" => &["cursor", "runtime_seconds", "profile_version"],
            "cancel_profile" => &["runtime_seconds", "profile_version"],
            _ => return Err(ProtocolError::UnsupportedOperation),
        };
        let expected_memory = specific.contains(&"profile_version")
            && fields.get("profile_version").and_then(Value::as_u64) == Some(3);
        let common = ["operation", "node", "request_id"];
        let expected_len = common.len() + specific.len() + usize::from(expected_memory);
        if fields.len() != expected_len
            || common
                .iter()
                .chain(specific)
                .any(|field| !fields.contains_key(*field))
            || (expected_memory && !fields.contains_key("memory_max_bytes"))
        {
            return Err(ProtocolError::InvalidFields);
        }

        let rid: RequestId = fields
            .get("request_id")
            .and_then(Value::as_str)
            .ok_or(ProtocolError::InvalidRequestId)?
            .parse()?;
        let node = fields
            .get("node")
            .and_then(Value::as_str)
            .ok_or(ProtocolError::InvalidNodeId)?
            .parse()?;
        let command = || {
            let value = fields
                .get("command")
                .and_then(Value::as_str)
                .ok_or(ProtocolError::InvalidCommand)?;
            ShellCommand::new(value.to_owned())
        };
        let cursor = || {
            let offset = fields
                .get("cursor")
                .and_then(Value::as_u64)
                .ok_or(ProtocolError::InvalidCursor)?;
            LegacyCursor::new(offset)
        };
        let binding = || {
            let seconds = fields
                .get("runtime_seconds")
                .and_then(Value::as_u64)
                .ok_or(ProtocolError::InvalidProfile)?;
            let version = fields
                .get("profile_version")
                .and_then(Value::as_u64)
                .ok_or(ProtocolError::InvalidProfile)?;
            let memory = fields
                .get("memory_max_bytes")
                .map(|v| v.as_u64().ok_or(ProtocolError::InvalidProfile))
                .transpose()?;
            ProfileBinding::from_wire(seconds, version, memory)
        };
        let operation = match op {
            "submit" => LegacyOperation::Submit {
                command: command()?,
            },
            "result" => LegacyOperation::Result { cursor: cursor()? },
            "cancel" => LegacyOperation::Cancel,
            "limits" => LegacyOperation::Limits,
            "runtime_profiles" => LegacyOperation::RuntimeProfiles,
            "submit_profile" => {
                let binding = binding()?;
                let profile = match fields.get("profile").and_then(Value::as_str) {
                    Some("standard") => ExecutionProfile::Standard,
                    Some("extended") => ExecutionProfile::Extended,
                    _ => return Err(ProtocolError::InvalidProfile),
                };
                if profile != binding.profile() {
                    return Err(ProtocolError::InvalidProfile);
                }
                LegacyOperation::SubmitProfile {
                    command: command()?,
                    binding,
                }
            }
            "result_profile" => LegacyOperation::ResultProfile {
                cursor: cursor()?,
                binding: binding()?,
            },
            "cancel_profile" => LegacyOperation::CancelProfile {
                binding: binding()?,
            },
            _ => return Err(ProtocolError::UnsupportedOperation),
        };
        Ok(Self::new(node, rid, operation))
    }

    /// Encode the exact legacy field set, without introducing new fields.
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        let mut fields = Map::new();
        fields.insert("operation".into(), self.operation.name().into());
        fields.insert("node".into(), self.node.as_str().into());
        fields.insert("request_id".into(), self.request_id.to_string().into());
        match &self.operation {
            LegacyOperation::Submit { command }
            | LegacyOperation::SubmitProfile { command, .. } => {
                fields.insert("command".into(), command.as_str().into());
            }
            LegacyOperation::Result { cursor } | LegacyOperation::ResultProfile { cursor, .. } => {
                fields.insert("cursor".into(), cursor.get().into());
            }
            _ => {}
        }
        if let Some(binding) = self.operation.binding() {
            fields.insert("runtime_seconds".into(), binding.runtime_seconds().into());
            fields.insert("profile_version".into(), binding.version().number().into());
            if binding.version() == ProfileWireVersion::RuntimeAndMemory {
                fields.insert(
                    "memory_max_bytes".into(),
                    binding.memory_bytes().get().into(),
                );
            }
            if matches!(self.operation, LegacyOperation::SubmitProfile { .. }) {
                fields.insert("profile".into(), binding.profile().wire_name().into());
            }
        }
        let bytes = serde_json::to_vec(&fields).map_err(|_| ProtocolError::InvalidJson)?;
        if bytes.len() > LEGACY_MAX_REQUEST_BYTES {
            return Err(ProtocolError::FrameTooLarge);
        }
        Ok(bytes)
    }
}

// Reject duplicate object keys throughout the bounded frame, including
// nested response progress. Do not deserialize nested values through a
// last-wins JSON map before duplicate detection.
struct StrictValue {
    value: Value,
    duplicates: bool,
}

impl StrictValue {
    fn scalar(value: Value) -> Self {
        Self {
            value,
            duplicates: false,
        }
    }
}

impl<'de> Deserialize<'de> for StrictValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StrictVisitor;

        impl<'de> Visitor<'de> for StrictVisitor {
            type Value = StrictValue;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON value")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(StrictValue::scalar(Value::Null))
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(StrictValue::scalar(v.into()))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(StrictValue::scalar(v.into()))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(StrictValue::scalar(v.into()))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                let n =
                    serde_json::Number::from_f64(v).ok_or_else(|| E::custom("invalid number"))?;
                Ok(StrictValue::scalar(Value::Number(n)))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(StrictValue::scalar(v.into()))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(StrictValue::scalar(v.into()))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                let mut duplicates = false;
                while let Some(item) = seq.next_element::<StrictValue>()? {
                    duplicates |= item.duplicates;
                    values.push(item.value);
                }
                Ok(StrictValue {
                    value: Value::Array(values),
                    duplicates,
                })
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut fields = Map::new();
                let mut duplicates = false;
                while let Some((key, item)) = map.next_entry::<String, StrictValue>()? {
                    duplicates |= item.duplicates;
                    duplicates |= fields.insert(key, item.value).is_some();
                }
                Ok(StrictValue {
                    value: Value::Object(fields),
                    duplicates,
                })
            }
        }
        deserializer.deserialize_any(StrictVisitor)
    }
}

pub(crate) fn decode_object(raw: &[u8], limit: usize) -> Result<Map<String, Value>, ProtocolError> {
    if raw.len() > limit {
        return Err(ProtocolError::FrameTooLarge);
    }
    let parsed: StrictValue =
        serde_json::from_slice(raw).map_err(|_| ProtocolError::InvalidJson)?;
    if parsed.duplicates {
        return Err(ProtocolError::DuplicateField);
    }
    match parsed.value {
        Value::Object(fields) => Ok(fields),
        _ => Err(ProtocolError::InvalidJson),
    }
}
