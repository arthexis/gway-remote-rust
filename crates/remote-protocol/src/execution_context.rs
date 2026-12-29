//! Typed, private process construction inputs. No shell interpolation,
//! filesystem probing, authentication or environment mutation occurs here.
use crate::{ProtocolError, legacy::decode_object};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, fmt};

const MAX_CONTEXT_BYTES: usize = 8192;
const MAX_CWD_BYTES: usize = 1024;
const MAX_ENVS: usize = 32;
const MAX_KEY_BYTES: usize = 128;
const MAX_VALUE_BYTES: usize = 4096;

/// Unambiguous path style. A future serving runtime must match its target OS
/// and validate actual directory identity before launch; never reinterpret a
/// POSIX path as a Windows rooted/UNC/device path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkingDirectoryStyle {
    Posix,
    WindowsDrive,
}

/// Absolute path syntax, to be validated on the actual target OS before
/// launch. We do not normalize or resolve symlinks on the gateway.
#[derive(Clone, PartialEq, Eq)]
pub struct WorkingDirectory {
    value: String,
    style: WorkingDirectoryStyle,
}
impl WorkingDirectory {
    pub fn new(value: String) -> Result<Self, ProtocolError> {
        let bytes = value.as_bytes();
        // POSIX absolute paths or absolute Windows drive paths. UNC and
        // device paths are not supported by this preview.
        // A POSIX-style value deliberately excludes backslashes, including
        // mixed leading separators which Windows treats as UNC/device paths.
        let posix = value.starts_with('/') && !value.starts_with("//") && !value.contains('\\');
        let windows = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\');
        if value.len() > MAX_CWD_BYTES || value.contains('\0') || !(posix || windows) {
            return Err(ProtocolError::InvalidWorkingDirectory);
        }
        let style = if posix {
            WorkingDirectoryStyle::Posix
        } else {
            WorkingDirectoryStyle::WindowsDrive
        };
        Ok(Self { value, style })
    }
    pub fn as_str(&self) -> &str {
        &self.value
    }
    pub const fn style(&self) -> WorkingDirectoryStyle {
        self.style
    }
}
impl fmt::Debug for WorkingDirectory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkingDirectory").finish_non_exhaustive()
    }
}

/// Environment overlay, provided as exact key/value pairs. Values are private
/// and never present in Debug or routine status. The runtime must validate OS
/// semantics, and must not forward unsafe loader/env options through sudo.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ExecutionContext {
    cwd: Option<WorkingDirectory>,
    envs: BTreeMap<String, String>,
}
impl fmt::Debug for ExecutionContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExecutionContext")
            .field("has_cwd", &self.cwd.is_some())
            .field("env_count", &self.envs.len())
            .finish_non_exhaustive()
    }
}
impl ExecutionContext {
    pub fn cwd(&self) -> Option<&WorkingDirectory> {
        self.cwd.as_ref()
    }
    pub fn envs(&self) -> &BTreeMap<String, String> {
        &self.envs
    }
    pub fn is_empty(&self) -> bool {
        self.cwd.is_none() && self.envs.is_empty()
    }
    /// Canonical encoding for private storage and digest only, not logging.
    pub fn canonical_value(&self) -> Value {
        let mut value = Map::new();
        if let Some(cwd) = self.cwd() {
            value.insert("cwd".to_owned(), json!(cwd.as_str()));
        }
        if !self.envs.is_empty() {
            value.insert("envs".to_owned(), json!(self.envs));
        }
        Value::Object(value)
    }
    /// The private stored representation uses the same strict parsing and
    /// limits as ingress. Distinguish omission from invalid null/type.
    pub fn decode_private(raw: &[u8]) -> Result<Self, ProtocolError> {
        let obj = decode_object(raw, MAX_CONTEXT_BYTES)?;
        if obj.keys().any(|k| !matches!(k.as_str(), "cwd" | "envs")) {
            return Err(ProtocolError::InvalidFields);
        }
        Self::from_fields(&obj)
    }
    pub(crate) fn from_fields(fields: &Map<String, Value>) -> Result<Self, ProtocolError> {
        let cwd = fields
            .get("cwd")
            .map(|v| {
                WorkingDirectory::new(
                    v.as_str()
                        .ok_or(ProtocolError::InvalidWorkingDirectory)?
                        .to_owned(),
                )
            })
            .transpose()?;
        let mut envs = BTreeMap::new();
        if let Some(v) = fields.get("envs") {
            let map = v.as_object().ok_or(ProtocolError::InvalidEnvironment)?;
            if map.len() > MAX_ENVS {
                return Err(ProtocolError::InvalidEnvironment);
            }
            // Portable keys; avoid case-only collisions that Windows would
            // silently combine. Values may contain shell characters, not NUL.
            let mut case_keys = std::collections::BTreeSet::new();
            for (key, val) in map {
                let value = val.as_str().ok_or(ProtocolError::InvalidEnvironment)?;
                let key_bytes = key.as_bytes();
                if key_bytes.is_empty()
                    || key_bytes.len() > MAX_KEY_BYTES
                    || !(key_bytes[0].is_ascii_alphabetic() || key_bytes[0] == b'_')
                    || !key_bytes
                        .iter()
                        .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    || !case_keys.insert(key.to_ascii_lowercase())
                    || value.len() > MAX_VALUE_BYTES
                    || value.contains('\0')
                {
                    return Err(ProtocolError::InvalidEnvironment);
                }
                envs.insert(key.clone(), value.to_owned());
            }
        }
        let context = Self { cwd, envs };
        if serde_json::to_vec(&context.canonical_value())
            .map_err(|_| ProtocolError::InvalidEnvironment)?
            .len()
            > MAX_CONTEXT_BYTES
        {
            return Err(ProtocolError::InvalidEnvironment);
        }
        Ok(context)
    }
}
