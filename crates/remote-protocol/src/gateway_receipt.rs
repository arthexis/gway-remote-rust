//! Public execution payloads after MCP envelope extraction. A correlated
//! observation is not authentication, admission, or evidence of a safe retry.
use crate::legacy::decode_object;
use crate::{
    BudgetCandidate, BudgetRequest, CancelObservation, GatewayExecArgs, LEGACY_MAX_REQUEST_BYTES,
    LegacyCursor, LegacyOperation, LegacyRequest, MAX_LEGACY_REPLY_BYTES, NodeId, NodeObservation,
    NodeReply, ProfileBinding, ProtocolError, RequestId, ResultObservation, TerminalState,
};
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GatewayResultArgs {
    request_id: RequestId,
    cursor: LegacyCursor,
}
impl GatewayResultArgs {
    pub fn decode(raw: &[u8]) -> Result<Self, ProtocolError> {
        let mut fields = decode_object(raw, LEGACY_MAX_REQUEST_BYTES)?;
        let request_id = request_id(&mut fields)?;
        let cursor = match fields.remove("cursor") {
            None => LegacyCursor::new(0)?,
            Some(v) => LegacyCursor::new(v.as_u64().ok_or(ProtocolError::InvalidCursor)?)?,
        };
        if !fields.is_empty() {
            return Err(ProtocolError::InvalidFields);
        }
        Ok(Self { request_id, cursor })
    }
    pub const fn request_id(self) -> RequestId {
        self.request_id
    }
    pub const fn cursor(self) -> LegacyCursor {
        self.cursor
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GatewayCancelArgs {
    request_id: RequestId,
}
impl GatewayCancelArgs {
    pub fn decode(raw: &[u8]) -> Result<Self, ProtocolError> {
        let mut fields = decode_object(raw, LEGACY_MAX_REQUEST_BYTES)?;
        let request_id = request_id(&mut fields)?;
        if !fields.is_empty() {
            return Err(ProtocolError::InvalidFields);
        }
        Ok(Self { request_id })
    }
    pub const fn request_id(self) -> RequestId {
        self.request_id
    }
}

/// Previously observed request binding; never substitute this for the
/// authenticated ledger lookup (principal, host identity and revocation).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GatewayJobBinding {
    node: NodeId,
    request_id: RequestId,
    profile: Option<ProfileBinding>,
}
impl GatewayJobBinding {
    pub const fn new(node: NodeId, request_id: RequestId, profile: Option<ProfileBinding>) -> Self {
        Self {
            node,
            request_id,
            profile,
        }
    }
    pub fn node(&self) -> &NodeId {
        &self.node
    }
    pub const fn request_id(&self) -> RequestId {
        self.request_id
    }
    pub const fn profile(&self) -> Option<ProfileBinding> {
        self.profile
    }
    fn legacy_result(&self, cursor: LegacyCursor) -> LegacyRequest {
        let operation = match self.profile {
            None => LegacyOperation::Result { cursor },
            Some(binding) => LegacyOperation::ResultProfile { cursor, binding },
        };
        LegacyRequest::new(self.node.clone(), self.request_id, operation)
    }
    fn legacy_cancel(&self) -> LegacyRequest {
        let operation = match self.profile {
            None => LegacyOperation::Cancel,
            Some(binding) => LegacyOperation::CancelProfile { binding },
        };
        LegacyRequest::new(self.node.clone(), self.request_id, operation)
    }
}

/// Ledger states are not worker states. Even a terminal ledger snapshot is
/// not a complete worker result and cannot provide output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedgerObservation {
    Reserved,
    Dispatching,
    Dispatched,
    Uncertain,
    Terminal(TerminalState),
}
impl LedgerObservation {
    fn parse(status: &str) -> Result<Self, ProtocolError> {
        Ok(match status {
            "reserved" => Self::Reserved,
            "dispatching" => Self::Dispatching,
            "dispatched" => Self::Dispatched,
            "uncertain" => Self::Uncertain,
            "succeeded" => Self::Terminal(TerminalState::Succeeded),
            "failed" => Self::Terminal(TerminalState::Failed),
            "cancelled" => Self::Terminal(TerminalState::Cancelled),
            "timed_out" => Self::Terminal(TerminalState::TimedOut),
            "unknown" => Self::Terminal(TerminalState::Unknown),
            _ => return Err(ProtocolError::InvalidStatus),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatewayRejection {
    CapacityExhausted,
    CapacityOrAdmission,
    DispatchDeadlineExhausted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GatewayStartObservation {
    Ledger(LedgerObservation),
    Rejected(GatewayRejection),
    InlineResult(ResultObservation),
    InlineUnavailable { ledger: LedgerObservation },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GatewayStartReceipt {
    binding: GatewayJobBinding,
    observation: GatewayStartObservation,
}
impl GatewayStartReceipt {
    pub fn binding(&self) -> &GatewayJobBinding {
        &self.binding
    }
    pub fn observation(&self) -> &GatewayStartObservation {
        &self.observation
    }

    pub fn decode_for(args: &GatewayExecArgs, raw: &[u8]) -> Result<Self, ProtocolError> {
        args.require_legacy_compatible()?;
        let mut fields = decode_object(raw, MAX_LEGACY_REPLY_BYTES)?;
        correlate(&mut fields, args.node(), args.request_id())?;
        let status = take_text(&mut fields, "status")?;
        // Inline ordinary results are node receipts, not a bare ledger state.
        if fields.contains_key("schema") {
            if !matches!(args.budget(), BudgetRequest::Legacy)
                || args.wait().get() == 0
                || !matches!(
                    status.as_str(),
                    "succeeded" | "failed" | "cancelled" | "timed_out"
                )
            {
                return Err(ProtocolError::InvalidReceipt);
            }
            let binding = GatewayJobBinding::new(args.node().clone(), args.request_id(), None);
            let result = node_result(&binding, LegacyCursor::new(0)?, raw)?;
            return Ok(Self {
                binding,
                observation: GatewayStartObservation::InlineResult(result),
            });
        }
        // During inline polling the gateway can return a compact failed or
        // unavailable terminal ledger observation before returning to the
        // client. It is not a worker receipt.
        if fields.contains_key("result_available") {
            if !matches!(args.budget(), BudgetRequest::Legacy)
                || args.wait().get() == 0
                || !matches!(
                    status.as_str(),
                    "succeeded" | "failed" | "cancelled" | "timed_out"
                )
            {
                return Err(ProtocolError::InvalidReceipt);
            }
            fields.insert("status".to_owned(), Value::String(status));
            let observation = match compact(&mut fields, None)? {
                Compact::Rejected(reason) => GatewayStartObservation::Rejected(reason),
                Compact::Unavailable(ledger) => {
                    GatewayStartObservation::InlineUnavailable { ledger }
                }
            };
            return Ok(Self {
                binding: GatewayJobBinding::new(args.node().clone(), args.request_id(), None),
                observation,
            });
        }
        let profile = if fields.contains_key("profile") {
            let name = take_text(&mut fields, "profile")?;
            let binding = take_profile(&mut fields)?;
            if binding.profile().wire_name() != name {
                return Err(ProtocolError::MismatchedReceipt);
            }
            Some(binding)
        } else {
            None
        };
        let choice = match profile {
            Some(binding) => BudgetCandidate::Profile(binding.profile()),
            None => BudgetCandidate::Legacy,
        };
        if !args.budget().candidates().contains(&choice) {
            return Err(ProtocolError::MismatchedReceipt);
        }
        if let (BudgetRequest::Auto(min), Some(binding)) = (args.budget(), profile)
            && binding.memory_bytes() < min.memory().bytes()
        {
            return Err(ProtocolError::MismatchedReceipt);
        }
        let state = LedgerObservation::parse(&status)?;
        let observation = if fields.contains_key("reason") {
            if state != LedgerObservation::Terminal(TerminalState::Failed) {
                return Err(ProtocolError::InvalidReceipt);
            }
            GatewayStartObservation::Rejected(rejection(
                &take_text(&mut fields, "reason")?,
                profile,
            )?)
        } else {
            GatewayStartObservation::Ledger(state)
        };
        if !fields.is_empty() {
            return Err(ProtocolError::InvalidReceipt);
        }
        Ok(Self {
            binding: GatewayJobBinding::new(args.node().clone(), args.request_id(), profile),
            observation,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GatewayResultObservation {
    Worker(ResultObservation),
    Unavailable { ledger: LedgerObservation },
    Rejected(GatewayRejection),
}
impl GatewayResultObservation {
    pub fn decode_for(
        args: GatewayResultArgs,
        binding: &GatewayJobBinding,
        raw: &[u8],
    ) -> Result<Self, ProtocolError> {
        if args.request_id != binding.request_id {
            return Err(ProtocolError::MismatchedReceipt);
        }
        let mut fields = decode_object(raw, MAX_LEGACY_REPLY_BYTES)?;
        correlate(&mut fields, &binding.node, binding.request_id)?;
        if fields.contains_key("schema") {
            return node_result(binding, args.cursor, raw).map(Self::Worker);
        }
        match compact(&mut fields, binding.profile)? {
            Compact::Rejected(reason) => Ok(Self::Rejected(reason)),
            Compact::Unavailable(ledger) => Ok(Self::Unavailable { ledger }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatewayCancelObservation {
    Worker(CancelObservation),
    Rejected(GatewayRejection),
}
impl GatewayCancelObservation {
    pub fn decode_for(
        args: GatewayCancelArgs,
        binding: &GatewayJobBinding,
        raw: &[u8],
    ) -> Result<Self, ProtocolError> {
        if args.request_id != binding.request_id {
            return Err(ProtocolError::MismatchedReceipt);
        }
        let mut fields = decode_object(raw, MAX_LEGACY_REPLY_BYTES)?;
        correlate(&mut fields, &binding.node, binding.request_id)?;
        if fields.contains_key("result_available") {
            return match compact(&mut fields, binding.profile)? {
                Compact::Rejected(reason) => Ok(Self::Rejected(reason)),
                Compact::Unavailable(_) => Err(ProtocolError::InvalidReceipt),
            };
        }
        match NodeReply::decode_for(&binding.legacy_cancel(), raw)?.observation() {
            NodeObservation::Cancel(observation) => Ok(Self::Worker(*observation)),
            _ => Err(ProtocolError::InvalidReceipt),
        }
    }
}

enum Compact {
    Rejected(GatewayRejection),
    Unavailable(LedgerObservation),
}
fn compact(
    fields: &mut Map<String, Value>,
    profile: Option<ProfileBinding>,
) -> Result<Compact, ProtocolError> {
    if fields.remove("result_available") != Some(Value::Bool(false)) {
        return Err(ProtocolError::InvalidReceipt);
    }
    let state = LedgerObservation::parse(&take_text(fields, "status")?)?;
    let reason = take_text(fields, "reason")?;
    let observation = if reason == "node_result_unavailable" {
        // Legacy transport failure omits profile metadata even for a profiled job.
        if state == LedgerObservation::Reserved {
            return Err(ProtocolError::InvalidReceipt);
        }
        Compact::Unavailable(state)
    } else {
        if state != LedgerObservation::Terminal(TerminalState::Failed) {
            return Err(ProtocolError::InvalidReceipt);
        }
        if let Some(expected) = profile
            && take_profile(fields)? != expected
        {
            return Err(ProtocolError::MismatchedReceipt);
        }
        Compact::Rejected(rejection(&reason, profile)?)
    };
    if !fields.is_empty() {
        return Err(ProtocolError::InvalidReceipt);
    }
    Ok(observation)
}
fn rejection(
    reason: &str,
    profile: Option<ProfileBinding>,
) -> Result<GatewayRejection, ProtocolError> {
    match (reason, profile) {
        ("capacity_exhausted", None) => Ok(GatewayRejection::CapacityExhausted),
        ("capacity_or_admission", Some(_)) => Ok(GatewayRejection::CapacityOrAdmission),
        ("dispatch_deadline_exhausted", Some(_)) => Ok(GatewayRejection::DispatchDeadlineExhausted),
        _ => Err(ProtocolError::InvalidReceipt),
    }
}
fn node_result(
    binding: &GatewayJobBinding,
    cursor: LegacyCursor,
    raw: &[u8],
) -> Result<ResultObservation, ProtocolError> {
    match NodeReply::decode_for(&binding.legacy_result(cursor), raw)?.observation() {
        NodeObservation::Result(result) => Ok(result.clone()),
        _ => Err(ProtocolError::InvalidReceipt),
    }
}
fn request_id(fields: &mut Map<String, Value>) -> Result<RequestId, ProtocolError> {
    fields
        .remove("request_id")
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or(ProtocolError::InvalidRequestId)?
        .parse()
}
fn correlate(
    fields: &mut Map<String, Value>,
    node: &NodeId,
    id: RequestId,
) -> Result<(), ProtocolError> {
    let observed: NodeId = take_text(fields, "node")?.parse()?;
    if &observed != node || request_id(fields)? != id {
        return Err(ProtocolError::MismatchedReceipt);
    }
    Ok(())
}
fn take_text(fields: &mut Map<String, Value>, key: &str) -> Result<String, ProtocolError> {
    match fields.remove(key) {
        Some(Value::String(value)) => Ok(value),
        _ => Err(ProtocolError::InvalidReceipt),
    }
}
fn take_profile(fields: &mut Map<String, Value>) -> Result<ProfileBinding, ProtocolError> {
    let number = |value: Value| value.as_u64().ok_or(ProtocolError::InvalidProfile);
    let runtime = number(
        fields
            .remove("runtime_seconds")
            .ok_or(ProtocolError::InvalidProfile)?,
    )?;
    let version = number(
        fields
            .remove("profile_version")
            .ok_or(ProtocolError::InvalidProfile)?,
    )?;
    let memory = fields.remove("memory_max_bytes").map(number).transpose()?;
    ProfileBinding::from_wire(runtime, version, memory)
}
