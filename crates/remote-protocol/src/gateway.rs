//! Pure public node_exec arguments. A valid request is not authority and
//! profile candidates are not an admission or scheduling decision.
use crate::legacy::decode_object;
use crate::{
    ExecutionContext, ExecutionProfile, LEGACY_MAX_REQUEST_BYTES, LEGACY_MEMORY_BYTES,
    LEGACY_RUNTIME_SECONDS, Mebibytes, NodeId, ProfileBinding, ProtocolError, RequestId, Seconds,
    ShellCommand,
};
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaitSeconds(u8);
impl WaitSeconds {
    pub const fn new(seconds: u8) -> Result<Self, ProtocolError> {
        if seconds <= 10 {
            Ok(Self(seconds))
        } else {
            Err(ProtocolError::InvalidWait)
        }
    }
    pub const fn get(self) -> u8 {
        self.0
    }
}
impl Default for WaitSeconds {
    fn default() -> Self {
        Self(10)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetCandidate {
    Legacy,
    Profile(ExecutionProfile),
}

/// Nonzero minima which can fit at least one legacy contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoMinima {
    runtime: Seconds,
    memory: Mebibytes,
}
impl AutoMinima {
    pub fn new(runtime: Seconds, memory: Mebibytes) -> Result<Self, ProtocolError> {
        if runtime.get() > ExecutionProfile::Extended.runtime_seconds()
            || memory.bytes() > ExecutionProfile::Extended.memory_bytes()
        {
            return Err(ProtocolError::InvalidBudget);
        }
        Ok(Self { runtime, memory })
    }
    pub const fn runtime(self) -> Seconds {
        self.runtime
    }
    pub const fn memory(self) -> Mebibytes {
        self.memory
    }

    /// Ordered candidates from the legacy contract based solely on minima.
    /// These are observations of protocol limits, not available node capacity.
    pub fn candidates(self) -> Vec<BudgetCandidate> {
        if self.runtime.get() <= LEGACY_RUNTIME_SECONDS
            && self.memory.bytes() <= LEGACY_MEMORY_BYTES
        {
            return vec![BudgetCandidate::Legacy];
        }
        [ExecutionProfile::Standard, ExecutionProfile::Extended]
            .into_iter()
            .filter(|p| {
                self.runtime.get() <= p.runtime_seconds() && self.memory.bytes() <= p.memory_bytes()
            })
            .map(BudgetCandidate::Profile)
            .collect()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetRequest {
    Legacy,
    Explicit(ExecutionProfile),
    Auto(AutoMinima),
}
impl BudgetRequest {
    pub fn candidates(self) -> Vec<BudgetCandidate> {
        match self {
            Self::Legacy => vec![BudgetCandidate::Legacy],
            Self::Explicit(p) => vec![BudgetCandidate::Profile(p)],
            Self::Auto(m) => m.candidates(),
        }
    }

    /// Verify the concrete negotiated contract, including the legacy v2
    /// memory limit. A matching profile name alone is not enough for auto.
    /// This is budget compatibility, not live capacity or authorization.
    pub fn accepts_binding(self, binding: Option<ProfileBinding>) -> bool {
        let candidate = match binding {
            None => BudgetCandidate::Legacy,
            Some(profile) => BudgetCandidate::Profile(profile.profile()),
        };
        if !self.candidates().contains(&candidate) {
            return false;
        }
        match (self, binding) {
            (Self::Auto(min), Some(profile)) => {
                profile.runtime_seconds() >= min.runtime().get()
                    && profile.memory_bytes() >= min.memory().bytes()
            }
            _ => true,
        }
    }
}

/// Public MCP node_exec arguments, no principal field: identity comes from
/// the authenticated caller, never a JSON argument supplied by that caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GatewayExecArgs {
    node: NodeId,
    request_id: RequestId,
    command: ShellCommand,
    wait: WaitSeconds,
    budget: BudgetRequest,
    become_requested: bool,
    context: ExecutionContext,
}
impl GatewayExecArgs {
    pub fn node(&self) -> &NodeId {
        &self.node
    }
    pub const fn request_id(&self) -> RequestId {
        self.request_id
    }
    pub fn command(&self) -> &ShellCommand {
        &self.command
    }
    pub const fn wait(&self) -> WaitSeconds {
        self.wait
    }
    pub const fn budget(&self) -> BudgetRequest {
        self.budget
    }
    /// Request OS privilege elevation by the authorized installation account.
    /// Not a new authentication grant and not proof that elevation succeeded.
    pub const fn become_requested(&self) -> bool {
        self.become_requested
    }
    pub fn context(&self) -> &ExecutionContext {
        &self.context
    }
    /// Existing Python internal wire has no typed elevation or execution context.
    /// Never encode it as a shell prefix or silently downgrade it.
    pub fn require_legacy_compatible(&self) -> Result<(), ProtocolError> {
        if self.become_requested {
            Err(ProtocolError::UnsupportedElevation)
        } else if !self.context.is_empty() {
            Err(ProtocolError::UnsupportedExecutionContext)
        } else {
            Ok(())
        }
    }
    /// Negotiated or automatic profile execution uses asynchronous receipts.
    pub const fn effective_inline_wait(&self) -> WaitSeconds {
        match self.budget {
            BudgetRequest::Legacy => self.wait,
            _ => WaitSeconds(0),
        }
    }

    pub fn decode(raw: &[u8]) -> Result<Self, ProtocolError> {
        let fields = decode_object(raw, LEGACY_MAX_REQUEST_BYTES)?;
        const REQUIRED: [&str; 3] = ["node", "request_id", "command"];
        const OPTIONAL: [&str; 7] = [
            "wait_seconds",
            "profile",
            "min_runtime_seconds",
            "min_memory_mib",
            "become",
            "cwd",
            "envs",
        ];
        if REQUIRED.iter().any(|k| !fields.contains_key(*k))
            || fields
                .keys()
                .any(|k| !REQUIRED.contains(&k.as_str()) && !OPTIONAL.contains(&k.as_str()))
        {
            return Err(ProtocolError::InvalidFields);
        }
        let node = fields
            .get("node")
            .and_then(Value::as_str)
            .ok_or(ProtocolError::InvalidNodeId)?
            .parse()?;
        let request_id = fields
            .get("request_id")
            .and_then(Value::as_str)
            .ok_or(ProtocolError::InvalidRequestId)?
            .parse()?;
        let command = ShellCommand::new(
            fields
                .get("command")
                .and_then(Value::as_str)
                .ok_or(ProtocolError::InvalidCommand)?
                .to_owned(),
        )?;
        let wait = match fields.get("wait_seconds") {
            None => WaitSeconds::default(),
            Some(v) => WaitSeconds::new(
                v.as_u64()
                    .and_then(|n| u8::try_from(n).ok())
                    .ok_or(ProtocolError::InvalidWait)?,
            )?,
        };
        let budget = parse_budget(&fields)?;
        let become_requested = match fields.get("become") {
            None => false,
            Some(v) => v.as_bool().ok_or(ProtocolError::InvalidBecome)?,
        };
        let context = ExecutionContext::from_fields(&fields)?;
        Ok(Self {
            node,
            request_id,
            command,
            wait,
            budget,
            become_requested,
            context,
        })
    }
}

fn parse_budget(fields: &Map<String, Value>) -> Result<BudgetRequest, ProtocolError> {
    let has_minima =
        fields.contains_key("min_runtime_seconds") || fields.contains_key("min_memory_mib");
    let profile = match fields.get("profile") {
        None => None,
        Some(v) => Some(v.as_str().ok_or(ProtocolError::InvalidProfile)?),
    };
    if profile == Some("auto") {
        let minimum = |key: &str| {
            fields
                .get(key)
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .ok_or(ProtocolError::InvalidBudget)
        };
        return Ok(BudgetRequest::Auto(AutoMinima::new(
            Seconds::new(minimum("min_runtime_seconds")?)?,
            Mebibytes::new(minimum("min_memory_mib")?)?,
        )?));
    }
    if has_minima {
        return Err(ProtocolError::InvalidBudget);
    }
    match profile {
        None => Ok(BudgetRequest::Legacy),
        Some("standard") => Ok(BudgetRequest::Explicit(ExecutionProfile::Standard)),
        Some("extended") => Ok(BudgetRequest::Explicit(ExecutionProfile::Extended)),
        _ => Err(ProtocolError::InvalidProfile),
    }
}
