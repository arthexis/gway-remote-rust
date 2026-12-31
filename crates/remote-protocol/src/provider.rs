//! Complete provider declaration v1. Validation does not confer authority.
use crate::{
    CommitSha, ProtocolError, Sha256Digest, WorkingDirectory, WorkingDirectoryStyle,
    legacy::decode_object,
};
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::Value;
use std::{fmt, marker::PhantomData};

mod invocation;
pub use invocation::{InvocationError, ProviderInvocation, decode_invocation_result};
mod publication;
pub use publication::{CatalogSnapshot, CatalogWireError, MAX_CATALOG_BYTES};
mod schema;
pub use schema::{ProviderSchema, SchemaType};

pub const MAX_MANIFEST_BYTES: usize = 512 * 1024;
const MAX_TOOLS: usize = 64;
const MAX_ARGV: usize = 32;
const MAX_ARG_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManifestError {
    Size,
    Depth,
    Json,
    DuplicateKey,
    Fields,
    Version,
    Name,
    DuplicateTool,
    Transport,
    Schema,
    TraceContext,
}

impl ManifestError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Size => "provider_manifest_size",
            Self::Depth => "provider_manifest_depth",
            Self::Json => "provider_manifest_json",
            Self::DuplicateKey => "provider_manifest_duplicate_key",
            Self::Fields => "provider_manifest_fields",
            Self::Version => "provider_manifest_version",
            Self::Name => "provider_manifest_name",
            Self::DuplicateTool => "provider_manifest_duplicate_tool",
            Self::Transport => "provider_manifest_transport",
            Self::Schema => "provider_manifest_schema",
            Self::TraceContext => "provider_trace_context",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderScope {
    Read,
    Execute,
}

// Present values must deserialize as T. Omission is distinct from null.
fn optional<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

// Derived struct visitors also implement positional sequence decoding.
// Expose only the map entry point where the wire requires named fields.
fn object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    struct NamedObject<T>(PhantomData<fn() -> T>);

    impl<'de, T: Deserialize<'de>> de::Visitor<'de> for NamedObject<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a JSON object with named fields")
        }

        fn visit_map<M: de::MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
            T::deserialize(de::value::MapAccessDeserializer::new(map))
        }
    }

    d.deserialize_map(NamedObject(PhantomData))
}

fn optional_object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    object(d).map(Some)
}

// Serde's generic enum decoder also supports externally tagged maps.
// The manifest wire format uses exact, case-sensitive string tags.
fn string_enum<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    let tag = String::deserialize(d)?;
    T::deserialize(de::value::StringDeserializer::new(tag))
}

pub struct ProviderManifest(ManifestV1);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ManifestV1 {
    schema_version: u8,
    source_id: String,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    revision: Option<CommitSha>,
    #[serde(deserialize_with = "object")]
    transport: StdioTransport,
    tools: Vec<ProviderTool>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StdioTransport {
    #[serde(rename = "type", deserialize_with = "string_enum")]
    kind: TransportKind,
    executable: String,
    argv: Vec<String>,
    executable_sha256: Sha256Digest,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum TransportKind {
    Stdio,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProviderTool {
    name: String,
    description: String,
    input_schema: ProviderSchema,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    output_schema: Option<ProviderSchema>,
    #[serde(
        default,
        deserialize_with = "optional_object",
        skip_serializing_if = "Option::is_none"
    )]
    annotations: Option<ToolAnnotations>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ToolAnnotations {
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    read_only_hint: Option<bool>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    destructive_hint: Option<bool>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    idempotent_hint: Option<bool>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    open_world_hint: Option<bool>,
}

impl ProviderManifest {
    pub fn decode(raw: &[u8]) -> Result<Self, ManifestError> {
        if raw.len() > MAX_MANIFEST_BYTES {
            return Err(ManifestError::Size);
        }
        check_json_depth(raw)?;
        let fields = decode_object(raw, MAX_MANIFEST_BYTES).map_err(|error| match error {
            ProtocolError::DuplicateField => ManifestError::DuplicateKey,
            _ => ManifestError::Json,
        })?;
        if fields.get("schema_version").and_then(Value::as_u64) != Some(1) {
            return Err(ManifestError::Version);
        }
        if fields
            .get("transport")
            .and_then(Value::as_object)
            .and_then(|v| v.get("type"))
            .and_then(Value::as_str)
            != Some("stdio")
        {
            return Err(ManifestError::Transport);
        }
        // Validate schemas independently so unsupported keywords have their
        // own static diagnostic without reflecting any caller-supplied text.
        if let Some(tools) = fields.get("tools").and_then(Value::as_array) {
            if tools.len() > MAX_TOOLS {
                return Err(ManifestError::Size);
            }
            for tool in tools {
                let tool = tool.as_object().ok_or(ManifestError::Fields)?;
                schema::check_wire(tool.get("inputSchema").ok_or(ManifestError::Schema)?)?;
                if let Some(output) = tool.get("outputSchema") {
                    schema::check_wire(output)?;
                }
            }
        }
        let mut manifest: ManifestV1 =
            serde_json::from_value(Value::Object(fields)).map_err(|_| ManifestError::Fields)?;
        if !Self::valid_source_id(&manifest.source_id)
            || manifest
                .tools
                .iter()
                .any(|tool| !name_is_valid(&tool.name, 1, 64))
        {
            return Err(ManifestError::Name);
        }
        manifest.transport.validate()?;
        for tool in &manifest.tools {
            if !bounded_text(&tool.description, 1024) {
                return Err(ManifestError::Fields);
            }
        }
        manifest.tools.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        if manifest
            .tools
            .windows(2)
            .any(|pair| pair[0].name == pair[1].name)
        {
            return Err(ManifestError::DuplicateTool);
        }
        Ok(Self(manifest))
    }

    pub fn valid_source_id(source: &str) -> bool {
        name_is_valid(source, 2, 40) && !source.contains("__") && !source.ends_with('_')
    }

    pub fn source_id(&self) -> &str {
        &self.0.source_id
    }
    pub const fn revision(&self) -> Option<CommitSha> {
        self.0.revision
    }
    pub const fn transport(&self) -> &StdioTransport {
        &self.0.transport
    }
    pub fn tools(&self) -> &[ProviderTool] {
        &self.0.tools
    }

    /// Private canonical content. Digest this with SHA-256 for a stable
    /// registration binding. Do not log the content.
    pub fn canonical_json(&self) -> Result<Vec<u8>, ManifestError> {
        let mut value = serde_json::to_value(&self.0).map_err(|_| ManifestError::Json)?;
        value.sort_all_objects();
        serde_json::to_vec(&value).map_err(|_| ManifestError::Json)
    }

    pub fn namespaced_name(&self, local_name: &str) -> Option<String> {
        self.0
            .tools
            .binary_search_by(|tool| tool.name.as_str().cmp(local_name))
            .ok()
            .map(|_| format!("{}__{local_name}", self.0.source_id))
    }
}

fn check_json_depth(raw: &[u8]) -> Result<(), ManifestError> {
    let (mut depth, mut string, mut escaped) = (0usize, false, false);
    for &byte in raw {
        if string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                string = false;
            }
            continue;
        }
        match byte {
            b'"' => string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > 32 {
                    return Err(ManifestError::Depth);
                }
            }
            b'}' | b']' => depth = depth.checked_sub(1).ok_or(ManifestError::Json)?,
            _ => (),
        }
    }
    Ok(())
}

fn name_is_valid(name: &str, minimum: usize, maximum: usize) -> bool {
    (minimum..=maximum).contains(&name.len())
        && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn bounded_text(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value
            .chars()
            .all(|c| !c.is_control() || matches!(c, '\n' | '\t'))
}

impl StdioTransport {
    fn validate(&self) -> Result<(), ManifestError> {
        let path =
            WorkingDirectory::new(self.executable.clone()).map_err(|_| ManifestError::Transport)?;
        let rest = match path.style() {
            WorkingDirectoryStyle::Posix => &self.executable[1..],
            WorkingDirectoryStyle::WindowsDrive => &self.executable[3..],
        };
        let windows = path.style() == WorkingDirectoryStyle::WindowsDrive;
        let components = rest.split(|ch| ch == '/' || (windows && ch == '\\'));
        if components.into_iter().any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || part.eq_ignore_ascii_case("releases")
                || part.eq_ignore_ascii_case("previous")
                || (part.len() == 40 && part.bytes().all(|b| b.is_ascii_hexdigit()))
                || part.chars().any(char::is_control)
                || (windows
                    && (part.ends_with(['.', ' '])
                        || part.contains([':', '<', '>', '"', '|', '?', '*'])
                        || windows_device(part)))
        }) || (windows && self.executable.contains('/') && self.executable.contains('\\'))
            || self.argv.first() != Some(&self.executable)
            || self.argv.len() > MAX_ARGV
            || self
                .argv
                .iter()
                .any(|arg| arg.len() > MAX_ARG_BYTES || arg.chars().any(char::is_control))
        {
            return Err(ManifestError::Transport);
        }
        Ok(())
    }

    pub fn executable(&self) -> &str {
        &self.executable
    }
    pub fn argv(&self) -> &[String] {
        &self.argv
    }
    pub const fn executable_sha256(&self) -> Sha256Digest {
        self.executable_sha256
    }
}

fn windows_device(segment: &str) -> bool {
    let base = segment
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        base.strip_prefix(prefix).is_some_and(|s| {
            matches!(
                s,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

impl ProviderTool {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn description(&self) -> &str {
        &self.description
    }
    pub const fn input_schema(&self) -> &ProviderSchema {
        &self.input_schema
    }
    pub const fn output_schema(&self) -> Option<&ProviderSchema> {
        self.output_schema.as_ref()
    }
    pub fn required_scope(&self) -> ProviderScope {
        if self.annotations.as_ref().is_some_and(|hints| {
            hints.read_only_hint == Some(true) && hints.destructive_hint != Some(true)
        }) {
            ProviderScope::Read
        } else {
            ProviderScope::Execute
        }
    }
}

/// Optional W3C context v00. This is transport metadata, never manifest
/// content, a credential or a durable request identity.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ProviderTraceContext {
    trace_id: [u8; 16],
    parent_id: [u8; 8],
    flags: u8,
}
impl ProviderTraceContext {
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let invalid = ManifestError::TraceContext;
        let mut parts = text.split('-');
        if parts.next() != Some("00") {
            return Err(invalid);
        }
        let trace_id = parse_hex(parts.next().ok_or(invalid)?).ok_or(invalid)?;
        let parent = parse_hex(parts.next().ok_or(invalid)?).ok_or(invalid)?;
        let [flags] = parse_hex(parts.next().ok_or(invalid)?).ok_or(invalid)?;
        if parts.next().is_some() || trace_id == [0; 16] || parent == [0; 8] {
            return Err(invalid);
        }
        Ok(Self {
            trace_id,
            parent_id: parent,
            flags,
        })
    }
    pub const fn trace_id(&self) -> &[u8; 16] {
        &self.trace_id
    }
    pub const fn parent_id(&self) -> &[u8; 8] {
        &self.parent_id
    }
    pub const fn flags(&self) -> u8 {
        self.flags
    }
}

fn parse_hex<const N: usize>(value: &str) -> Option<[u8; N]> {
    if value.len() != N * 2 {
        return None;
    }
    let mut out = [0; N];
    for (byte, pair) in out.iter_mut().zip(value.as_bytes().as_chunks::<2>().0) {
        let digit = |b| match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        };
        *byte = digit(pair[0])? * 16 + digit(pair[1])?;
    }
    Some(out)
}
