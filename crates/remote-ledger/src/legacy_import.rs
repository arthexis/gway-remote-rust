//! Pure projection of one authoritative legacy Python gateway request.
//! No store access, writes, ownership grants, dispatch, or automatic cutover.
use super::*;
use remote_protocol::{CommitSha, ExecutionProfile, LEGACY_MEMORY_BYTES};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

/// Legacy rows don't have a request-kind column. A deployment-prefixed
/// command can also be an ordinary shell command. A trusted offline evidence
/// source, not the command prefix or a caller field, must resolve that case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyKindEvidence {
    InferExecution,
    ConfirmedExecution,
    ConfirmedDeployment,
}

#[derive(Clone, Copy)]
pub struct LegacyProfileRow<'a> {
    pub name: &'a str,
    pub seconds: i64,
    pub memory_max_bytes: i64,
    pub dispatch_allowed: i64,
}

/// Borrowed only during conversion. Deliberately not Debug or Serialize:
/// legacy plaintext command text may contain credentials or other secrets.
pub struct LegacyRequestRow<'a> {
    pub request_id: &'a str,
    pub principal: &'a str,
    pub node: &'a str,
    pub host_key_sha256: &'a str,
    pub command_sha256: &'a str,
    pub command: &'a str,
    pub created_at: &'a str,
    pub expires_at: &'a str,
    pub updated_at: &'a str,
    pub state: &'a str,
    pub profile: Option<LegacyProfileRow<'a>>,
    /// Evidence from the optional legacy rejection row, not a generic failure.
    pub rejection: Option<&'a str>,
    /// Evidence from the optional legacy pre-dispatch expiry row.
    pub expiry: Option<&'a str>,
    pub kind_evidence: LegacyKindEvidence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyProjectionError {
    InvalidIdentity,
    InvalidPayload,
    DigestMismatch,
    AmbiguousKind,
    InvalidProfile,
    InvalidTimestamp,
    InvalidState,
    ContradictoryEvidence,
}
impl LegacyProjectionError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidIdentity => "legacy_invalid_identity",
            Self::InvalidPayload => "legacy_invalid_payload",
            Self::DigestMismatch => "legacy_digest_mismatch",
            Self::AmbiguousKind => "legacy_ambiguous_kind",
            Self::InvalidProfile => "legacy_invalid_profile",
            Self::InvalidTimestamp => "legacy_invalid_timestamp",
            Self::InvalidState => "legacy_invalid_state",
            Self::ContradictoryEvidence => "legacy_contradictory_evidence",
        }
    }
}
impl fmt::Display for LegacyProjectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for LegacyProjectionError {}

/// Exact old ledger time format, representable as signed epoch microseconds.
/// Never round deadlines or reinterpret a timezone-less date as UTC.
fn micros(value: &str) -> Result<i64, LegacyProjectionError> {
    // The parser may truncate fractions after nine digits. Inspect the
    // original fractional token before parsing so a nonzero digit beyond
    // microsecond precision cannot disappear (including after nanoseconds).
    if let Some((_, fraction)) = value.split_once('.')
        && fraction
            .bytes()
            .take_while(u8::is_ascii_digit)
            .skip(6)
            .any(|digit| digit != b'0')
    {
        return Err(LegacyProjectionError::InvalidTimestamp);
    }
    let epoch = OffsetDateTime::parse(value, &Rfc3339)
        .map_err(|_| LegacyProjectionError::InvalidTimestamp)?
        .unix_timestamp_nanos();
    if epoch % 1_000 != 0 {
        return Err(LegacyProjectionError::InvalidTimestamp);
    }
    i64::try_from(epoch / 1_000).map_err(|_| LegacyProjectionError::InvalidTimestamp)
}

fn profile(
    row: Option<LegacyProfileRow<'_>>,
) -> Result<Option<ProfileBinding>, LegacyProjectionError> {
    let Some(row) = row else {
        return Ok(None);
    };
    let invalid = |_| LegacyProjectionError::InvalidProfile;
    let runtime = u64::try_from(row.seconds).map_err(invalid)?;
    let memory =
        u64::try_from(row.memory_max_bytes).map_err(|_| LegacyProjectionError::InvalidProfile)?;
    let selected = ExecutionProfile::from_runtime(runtime)
        .map_err(|_| LegacyProjectionError::InvalidProfile)?;
    // A nonzero dispatch_allowed is an unfinished or contradictory migration
    // snapshot. It does not grant an authorization in Rust.
    if selected.wire_name() != row.name || row.dispatch_allowed != 0 {
        return Err(LegacyProjectionError::InvalidProfile);
    }
    let (version, bytes) = if memory == LEGACY_MEMORY_BYTES.get() {
        (2, None)
    } else {
        (3, Some(memory))
    };
    ProfileBinding::from_wire(runtime, version, bytes)
        .map(Some)
        .map_err(|_| LegacyProjectionError::InvalidProfile)
}

fn deployment_payload(command: &str) -> Result<(), LegacyProjectionError> {
    let invalid = |_| LegacyProjectionError::InvalidPayload;
    let body = command
        .strip_prefix("deployment:")
        .ok_or(LegacyProjectionError::InvalidPayload)?;
    let [application, revision]: [String; 2] = serde_json::from_str(body).map_err(invalid)?;
    let bytes = application.as_bytes();
    if !(2..=40).contains(&bytes.len())
        || !bytes[0].is_ascii_lowercase()
        || !bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
        || revision.parse::<CommitSha>().is_err()
        || serde_json::to_string(&[application, revision]).map_err(invalid)? != body
    {
        return Err(LegacyProjectionError::InvalidPayload);
    }
    Ok(())
}

/// Project a legacy row into typed, replay-safe historical state. A later
/// read-only snapshot adapter will join authoritative legacy tables and
/// provide their evidence, then a staged importer will verify the full
/// corpus before installation. This pure function never imports by itself.
pub fn project_legacy_request(
    row: LegacyRequestRow<'_>,
) -> Result<RequestSnapshot, LegacyProjectionError> {
    let invalid = |_| LegacyProjectionError::InvalidIdentity;
    let id = row.request_id.parse().map_err(invalid)?;
    let principal = row
        .principal
        .parse()
        .map_err(|_| LegacyProjectionError::InvalidIdentity)?;
    let node = row
        .node
        .parse()
        .map_err(|_| LegacyProjectionError::InvalidIdentity)?;
    let key = row
        .host_key_sha256
        .parse()
        .map_err(|_| LegacyProjectionError::InvalidIdentity)?;
    let stored: Sha256Digest = row
        .command_sha256
        .parse()
        .map_err(|_| LegacyProjectionError::InvalidPayload)?;
    let exact_profile = profile(row.profile)?;
    let kind = match row.kind_evidence {
        LegacyKindEvidence::ConfirmedDeployment => {
            if exact_profile.is_some() {
                return Err(LegacyProjectionError::InvalidProfile);
            }
            deployment_payload(row.command)?;
            RequestKind::Deployment
        }
        LegacyKindEvidence::InferExecution
            if exact_profile.is_none() && row.command.starts_with("deployment:") =>
        {
            return Err(LegacyProjectionError::AmbiguousKind);
        }
        LegacyKindEvidence::InferExecution | LegacyKindEvidence::ConfirmedExecution => {
            if exact_profile.is_some() {
                RequestKind::ProfiledExecution
            } else {
                RequestKind::OrdinaryExecution
            }
        }
    };
    let owner = RequestOwner::from_trusted_ledger(id, principal, node, key, kind);
    let binding = if kind == RequestKind::Deployment {
        let tuple = [
            owner.node().as_str(),
            row.command,
            &owner.principal().to_string(),
            &owner.host_key().storage_digest().to_string(),
        ];
        let canonical =
            serde_json::to_vec(&tuple).map_err(|_| LegacyProjectionError::InvalidPayload)?;
        let calculated = Sha256Digest::from_bytes(Sha256::digest(canonical).into());
        RequestBinding::from_trusted_digest(owner, calculated, None)
            .map_err(|_| LegacyProjectionError::InvalidPayload)?
    } else {
        let command = ShellCommand::new(row.command.to_owned())
            .map_err(|_| LegacyProjectionError::InvalidPayload)?;
        RequestBinding::execution(owner, &command, exact_profile)
            .map_err(|_| LegacyProjectionError::InvalidPayload)?
    };
    if binding.payload_digest() != stored {
        return Err(LegacyProjectionError::DigestMismatch);
    }
    let created_at = micros(row.created_at)?;
    let expires_at = micros(row.expires_at)?;
    let updated_at = micros(row.updated_at)?;
    if expires_at <= created_at || updated_at < created_at {
        return Err(LegacyProjectionError::InvalidTimestamp);
    }

    // The legacy terminal state "failed" represents multiple outcomes;
    // only the associated committed rows can classify proven pre-dispatch
    // expiry/rejection. Do not infer either from wall clock or error strings.
    let state = match (row.rejection, row.expiry, row.state, kind) {
        (Some("capacity_or_admission"), None, "failed", RequestKind::OrdinaryExecution) => {
            LedgerState::Rejected(StartRejection::CapacityExhausted)
        }
        (Some("capacity_or_admission"), None, "failed", RequestKind::ProfiledExecution) => {
            LedgerState::Rejected(StartRejection::CapacityOrAdmission)
        }
        (None, Some("dispatch_deadline_exhausted"), "failed", RequestKind::ProfiledExecution) => {
            LedgerState::ExpiredBeforeDispatch
        }
        (None, None, raw, _) => match raw {
            "reserved" => LedgerState::Reserved,
            "dispatching" => LedgerState::Dispatching,
            "dispatched" => LedgerState::Dispatched,
            "uncertain" => LedgerState::Uncertain,
            "succeeded" => LedgerState::Terminal(TerminalState::Succeeded),
            "failed" => LedgerState::Terminal(TerminalState::Failed),
            "cancelled" => LedgerState::Terminal(TerminalState::Cancelled),
            "timed_out" => LedgerState::Terminal(TerminalState::TimedOut),
            "unknown" => LedgerState::Terminal(TerminalState::Unknown),
            _ => return Err(LegacyProjectionError::InvalidState),
        },
        _ => return Err(LegacyProjectionError::ContradictoryEvidence),
    };
    let worker_evidence = if matches!(state, LedgerState::Terminal(_)) {
        WorkerEvidence::HistoricalTerminal
    } else {
        WorkerEvidence::None
    };
    Ok(RequestSnapshot {
        binding,
        state,
        worker_evidence,
        cancel_requested: false,
        created_at,
        expires_at,
        updated_at,
    })
}
