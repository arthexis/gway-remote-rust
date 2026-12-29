//! Canonical observed node execution replies, not authentication or delivery.
use crate::legacy::decode_object;
use crate::{
    LegacyCursor, LegacyOperation, LegacyRequest, NodeId, ProfileBinding, ProfileWireVersion,
    ProtocolError, RequestId,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{fmt, str::FromStr};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub const MAX_LEGACY_REPLY_BYTES: usize = 131_072;
pub const MAX_LEGACY_OUTPUT_CHUNK_BYTES: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActiveState {
    Queued,
    Running,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalState {
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
    Unknown,
}

/// A worker state, not a delivery, authority, or externally verified effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState {
    Active(ActiveState),
    Terminal(TerminalState),
}
impl JobState {
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Active(ActiveState::Queued) => "queued",
            Self::Active(ActiveState::Running) => "running",
            Self::Terminal(TerminalState::Succeeded) => "succeeded",
            Self::Terminal(TerminalState::Failed) => "failed",
            Self::Terminal(TerminalState::Cancelled) => "cancelled",
            Self::Terminal(TerminalState::TimedOut) => "timed_out",
            Self::Terminal(TerminalState::Unknown) => "unknown",
        }
    }
    /// Queued launch failure is valid; same-state observation is not a transition.
    /// A terminal snapshot, including Unknown, is not reopened by this function.
    pub fn transition_to(self, next: Self) -> Result<Self, ProtocolError> {
        match (self, next) {
            (
                Self::Active(ActiveState::Queued),
                Self::Active(ActiveState::Running)
                | Self::Terminal(
                    TerminalState::Failed
                    | TerminalState::Cancelled
                    | TerminalState::TimedOut
                    | TerminalState::Unknown,
                ),
            )
            | (Self::Active(ActiveState::Running), Self::Terminal(_)) => Ok(next),
            _ => Err(ProtocolError::InvalidTransition),
        }
    }
}
impl FromStr for JobState {
    type Err = ProtocolError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "queued" => Ok(Self::Active(ActiveState::Queued)),
            "running" => Ok(Self::Active(ActiveState::Running)),
            "succeeded" => Ok(Self::Terminal(TerminalState::Succeeded)),
            "failed" => Ok(Self::Terminal(TerminalState::Failed)),
            "cancelled" => Ok(Self::Terminal(TerminalState::Cancelled)),
            "timed_out" => Ok(Self::Terminal(TerminalState::TimedOut)),
            "unknown" => Ok(Self::Terminal(TerminalState::Unknown)),
            _ => Err(ProtocolError::InvalidStatus),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiptIdentity {
    node: NodeId,
    request_id: RequestId,
    profile: Option<ProfileBinding>,
}
impl ReceiptIdentity {
    pub fn node(&self) -> &NodeId {
        &self.node
    }
    pub const fn request_id(&self) -> RequestId {
        self.request_id
    }
    pub const fn profile(&self) -> Option<ProfileBinding> {
        self.profile
    }
}

/// Only a correlated exact reason is classified as a pre-launch rejection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartRejection {
    CapacityExhausted,
    CapacityOrAdmission,
}
/// Accepted is not completed. Worker readiness remains explicitly uncertain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartObservation {
    Accepted,
    Rejected(StartRejection),
    UncertainWorkerReadiness,
}
/// Cancellation requested is not a terminal cancellation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelObservation {
    Requested,
    Terminal(TerminalState),
}

/// Validate a canonical offset-aware timestamp and preserve its wire text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timestamp(String);
impl Timestamp {
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn parse(value: &str) -> Result<Self, ProtocolError> {
        OffsetDateTime::parse(value, &Rfc3339).map_err(|_| ProtocolError::InvalidTimestamp)?;
        Ok(Self(value.to_owned()))
    }
}
/// Bounded text and cursor. Debug redacts contents.
#[derive(Clone, PartialEq, Eq)]
pub struct OutputChunk {
    stdout: String,
    stderr: String,
    truncated: bool,
    next_cursor: Option<LegacyCursor>,
}
impl OutputChunk {
    pub fn stdout(&self) -> &str {
        &self.stdout
    }
    pub fn stderr(&self) -> &str {
        &self.stderr
    }
    pub const fn truncated(&self) -> bool {
        self.truncated
    }
    pub const fn next_cursor(&self) -> Option<LegacyCursor> {
        self.next_cursor
    }
}
impl fmt::Debug for OutputChunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutputChunk")
            .field("stdout_bytes", &self.stdout.len())
            .field("stderr_bytes", &self.stderr.len())
            .field("truncated", &self.truncated)
            .field("next_cursor", &self.next_cursor)
            .finish()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub resume_cursor: LegacyCursor,
    pub available_bytes: LegacyCursor,
    pub cancel_requested: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResultObservation {
    Active {
        state: ActiveState,
        output: OutputChunk,
        started_at: Option<Timestamp>,
        progress: Option<Progress>,
    },
    Terminal {
        state: TerminalState,
        output: OutputChunk,
        exit_code: Option<i32>,
        started_at: Option<Timestamp>,
        finished_at: Option<Timestamp>,
    },
    /// Retained metadata only. No complete receipt or output is reconstructed.
    Expired { state: TerminalState },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeObservation {
    Start(StartObservation),
    Cancel(CancelObservation),
    Result(ResultObservation),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeReply {
    identity: ReceiptIdentity,
    observation: NodeObservation,
}
impl NodeReply {
    pub fn identity(&self) -> &ReceiptIdentity {
        &self.identity
    }
    pub fn observation(&self) -> &NodeObservation {
        &self.observation
    }

    /// Bind the response to the original request. Peer authentication and
    /// durable evidence belong to other layers. Decode errors after send
    /// cannot establish that a mutation was not sent.
    pub fn decode_for(request: &LegacyRequest, raw: &[u8]) -> Result<Self, ProtocolError> {
        let mut fields = decode_object(raw, MAX_LEGACY_REPLY_BYTES)?;
        let node: NodeId = string(&mut fields, "node")?.parse()?;
        let request_id: RequestId = string(&mut fields, "request_id")?.parse()?;
        if request.node() != &node || request.request_id() != request_id {
            return Err(ProtocolError::MismatchedReceipt);
        }
        let profile = request.operation().binding();
        if let Some(binding) = profile {
            let seconds = integer(&mut fields, "runtime_seconds")?;
            let version = integer(&mut fields, "profile_version")?;
            let memory = if binding.version() == ProfileWireVersion::RuntimeAndMemory {
                Some(integer(&mut fields, "memory_max_bytes")?)
            } else {
                if fields.contains_key("memory_max_bytes") {
                    return Err(ProtocolError::MismatchedReceipt);
                }
                None
            };
            if ProfileBinding::from_wire(seconds, version, memory)? != binding {
                return Err(ProtocolError::MismatchedReceipt);
            }
        }
        let status = string(&mut fields, "status")?;
        let observation = match request.operation() {
            LegacyOperation::Submit { .. } | LegacyOperation::SubmitProfile { .. } => {
                NodeObservation::Start(start(&mut fields, &status, profile.is_some())?)
            }
            LegacyOperation::Cancel | LegacyOperation::CancelProfile { .. } => {
                let value = if status == "cancel_requested" {
                    CancelObservation::Requested
                } else if let JobState::Terminal(state) = status.parse()? {
                    CancelObservation::Terminal(state)
                } else {
                    return Err(ProtocolError::InvalidStatus);
                };
                NodeObservation::Cancel(value)
            }
            LegacyOperation::Result { cursor } | LegacyOperation::ResultProfile { cursor, .. } => {
                NodeObservation::Result(result(&mut fields, status.parse()?, *cursor)?)
            }
            _ => return Err(ProtocolError::UnsupportedOperation),
        };
        if !fields.is_empty() {
            return Err(ProtocolError::InvalidReceipt);
        }
        Ok(Self {
            identity: ReceiptIdentity {
                node,
                request_id,
                profile,
            },
            observation,
        })
    }
}
fn string(fields: &mut Map<String, Value>, key: &str) -> Result<String, ProtocolError> {
    match fields.remove(key) {
        Some(Value::String(value)) => Ok(value),
        _ => Err(ProtocolError::InvalidReceipt),
    }
}
fn integer(fields: &mut Map<String, Value>, key: &str) -> Result<u64, ProtocolError> {
    fields
        .remove(key)
        .and_then(|v| v.as_u64())
        .ok_or(ProtocolError::InvalidReceipt)
}
fn boolean(fields: &mut Map<String, Value>, key: &str) -> Result<bool, ProtocolError> {
    fields
        .remove(key)
        .and_then(|v| v.as_bool())
        .ok_or(ProtocolError::InvalidReceipt)
}
fn optional_string(
    fields: &mut Map<String, Value>,
    key: &str,
) -> Result<Option<String>, ProtocolError> {
    match fields.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        _ => Err(ProtocolError::InvalidReceipt),
    }
}
fn optional_stamp(
    fields: &mut Map<String, Value>,
    key: &str,
) -> Result<Option<Timestamp>, ProtocolError> {
    optional_string(fields, key)?
        .map(|value| Timestamp::parse(&value))
        .transpose()
}
fn optional_exit(fields: &mut Map<String, Value>) -> Result<Option<i32>, ProtocolError> {
    match fields.remove("exit_code") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(value)) => value
            .as_i64()
            .and_then(|number| i32::try_from(number).ok())
            .map(Some)
            .ok_or(ProtocolError::InvalidReceipt),
        _ => Err(ProtocolError::InvalidReceipt),
    }
}
fn start(
    fields: &mut Map<String, Value>,
    status: &str,
    profiled: bool,
) -> Result<StartObservation, ProtocolError> {
    let reason = optional_string(fields, "reason")?;
    let stage = optional_string(fields, "failure_stage")?;
    match (status, reason.as_deref(), stage.as_deref(), profiled) {
        ("accepted", None, None, _) => Ok(StartObservation::Accepted),
        ("rejected", Some("capacity_exhausted"), None, false) => Ok(StartObservation::Rejected(
            StartRejection::CapacityExhausted,
        )),
        ("rejected", Some("capacity_or_admission"), None, true) => Ok(StartObservation::Rejected(
            StartRejection::CapacityOrAdmission,
        )),
        ("rejected", None, Some("worker_readiness"), false) => {
            Ok(StartObservation::UncertainWorkerReadiness)
        }
        _ => Err(ProtocolError::InvalidReceipt),
    }
}
fn result(
    fields: &mut Map<String, Value>,
    state: JobState,
    requested_cursor: LegacyCursor,
) -> Result<ResultObservation, ProtocolError> {
    if integer(fields, "schema")? != 1 {
        return Err(ProtocolError::InvalidReceipt);
    }
    let stdout = string(fields, "stdout")?;
    let stderr = string(fields, "stderr")?;
    // The worker slices the original byte stream at 16 KiB, then decodes
    // invalid UTF-8 with replacement. A single invalid byte can expand to
    // a three-byte replacement character. Bound the minimum possible
    // source bytes, not the rendered UTF-8 length alone. Do not infer an
    // exact source length or cursor from text: replacement is lossy.
    let replacements = stdout.chars().filter(|&c| c == '\u{fffd}').count();
    let minimum_source_bytes = stdout.len() - 2 * replacements;
    if minimum_source_bytes + stderr.len() > MAX_LEGACY_OUTPUT_CHUNK_BYTES {
        return Err(ProtocolError::InvalidOutput);
    }
    let truncated = boolean(fields, "truncated")?;
    let next_cursor = optional_string(fields, "cursor")?
        .map(|s| {
            let value = s.parse::<u64>().map_err(|_| ProtocolError::InvalidCursor)?;
            if value.to_string() != s {
                return Err(ProtocolError::InvalidCursor);
            }
            LegacyCursor::new(value)
        })
        .transpose()?;
    let requested = requested_cursor.get();
    let maximum_next = requested + MAX_LEGACY_OUTPUT_CHUNK_BYTES as u64;
    if next_cursor.is_some_and(|next| next.get() < requested || next.get() > maximum_next) {
        return Err(ProtocolError::MismatchedReceipt);
    }
    let output = OutputChunk {
        stdout,
        stderr,
        truncated,
        next_cursor,
    };
    let exit_code = optional_exit(fields)?;
    let started_at = optional_stamp(fields, "started_at")?;
    let finished_at = optional_stamp(fields, "finished_at")?;
    let reason = optional_string(fields, "reason")?;
    let available = match fields.remove("result_available") {
        None => true,
        Some(Value::Bool(value)) => value,
        _ => return Err(ProtocolError::InvalidReceipt),
    };
    let progress = fields
        .remove("progress")
        .map(|v| {
            let Value::Object(mut values) = v else {
                return Err(ProtocolError::InvalidReceipt);
            };
            let resume_cursor = LegacyCursor::new(integer(&mut values, "resume_cursor")?)?;
            let available_bytes = LegacyCursor::new(integer(&mut values, "available_bytes")?)?;
            let cancel_requested = boolean(&mut values, "cancel_requested")?;
            if !values.is_empty() {
                return Err(ProtocolError::InvalidReceipt);
            }
            Ok(Progress {
                resume_cursor,
                available_bytes,
                cancel_requested,
            })
        })
        .transpose()?;
    if let Some(progress) = progress {
        let resume = progress.resume_cursor.get();
        let available_bytes = progress.available_bytes.get();
        // A caller may request past the currently available end, so a
        // resume cursor equal to that request is valid even beyond EOF.
        if resume < requested
            || resume > maximum_next
            || resume > available_bytes.max(requested)
            || output.next_cursor.is_some_and(|next| next.get() != resume)
        {
            return Err(ProtocolError::MismatchedReceipt);
        }
    }
    if !available {
        if let JobState::Terminal(state) = state
            && reason.as_deref() == Some("result_expired")
            && output.stdout.is_empty()
            && output.stderr.is_empty()
            && output.truncated
            && output.next_cursor.is_none()
            && exit_code.is_none()
            && started_at.is_none()
            && finished_at.is_none()
            && progress.is_none()
        {
            return Ok(ResultObservation::Expired { state });
        }
        return Err(ProtocolError::InvalidReceipt);
    }
    if reason.is_some() {
        return Err(ProtocolError::InvalidReceipt);
    }
    match state {
        JobState::Active(state) if exit_code.is_none() && finished_at.is_none() => {
            Ok(ResultObservation::Active {
                state,
                output,
                started_at,
                progress,
            })
        }
        JobState::Terminal(state)
            if progress.is_none()
                && (state != TerminalState::Succeeded || exit_code == Some(0)) =>
        {
            Ok(ResultObservation::Terminal {
                state,
                output,
                exit_code,
                started_at,
                finished_at,
            })
        }
        _ => Err(ProtocolError::InvalidReceipt),
    }
}

mod encode;
