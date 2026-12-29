//! Safe, stable diagnostics for parsing. No source strings or credentials.
use serde::Serialize;
use std::fmt;

/// Errors from pure validation, never proof of a remote operation's outcome.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolError {
    FrameTooLarge,
    InvalidJson,
    DuplicateField,
    InvalidFields,
    InvalidOperation,
    UnsupportedOperation,
    InvalidRequestId,
    InvalidNodeId,
    InvalidCommitSha,
    InvalidDigest,
    InvalidCommand,
    InvalidBecome,
    InvalidWorkingDirectory,
    InvalidEnvironment,
    UnsupportedExecutionContext,
    UnsupportedElevation,
    InvalidCursor,
    InvalidProfile,
    InvalidBudget,
    RandomUnavailable,
    InvalidReceipt,
    MismatchedReceipt,
    InvalidStatus,
    InvalidTimestamp,
    InvalidOutput,
    InvalidTransition,
    InvalidWait,
    InvalidCapabilities,
}

impl ProtocolError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::FrameTooLarge => "frame_too_large",
            Self::InvalidJson => "invalid_json",
            Self::DuplicateField => "duplicate_field",
            Self::InvalidFields => "invalid_fields",
            Self::InvalidOperation => "invalid_operation",
            Self::UnsupportedOperation => "unsupported_operation",
            Self::InvalidRequestId => "invalid_request_id",
            Self::InvalidNodeId => "invalid_node_id",
            Self::InvalidCommitSha => "invalid_commit_sha",
            Self::InvalidDigest => "invalid_digest",
            Self::InvalidCommand => "invalid_command",
            Self::InvalidBecome => "invalid_become",
            Self::InvalidWorkingDirectory => "invalid_working_directory",
            Self::InvalidEnvironment => "invalid_environment",
            Self::UnsupportedExecutionContext => "unsupported_execution_context",
            Self::UnsupportedElevation => "unsupported_elevation",
            Self::InvalidCursor => "invalid_cursor",
            Self::InvalidProfile => "invalid_profile",
            Self::InvalidBudget => "invalid_budget",
            Self::RandomUnavailable => "random_unavailable",
            Self::InvalidReceipt => "invalid_receipt",
            Self::MismatchedReceipt => "mismatched_receipt",
            Self::InvalidStatus => "invalid_status",
            Self::InvalidTimestamp => "invalid_timestamp",
            Self::InvalidOutput => "invalid_output",
            Self::InvalidTransition => "invalid_transition",
            Self::InvalidWait => "invalid_wait",
            Self::InvalidCapabilities => "invalid_capabilities",
        }
    }
}
impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for ProtocolError {}
