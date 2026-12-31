//! Bounded laboratory provider request and correlated response envelopes.
use super::*;
use crate::{NodeId, RequestId};

const MAX_FRAME: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvocationError {
    Frame,
    Trace,
    Correlation,
}

pub struct ProviderInvocation {
    pub request_id: RequestId,
    pub node: NodeId,
    pub installation: RequestId,
    pub epoch: i64,
    pub source: String,
    pub generation: i64,
    pub tool: String,
    pub arguments: Value,
    pub trace: Option<ProviderTraceContext>,
}

fn frame(raw: &[u8]) -> Result<serde_json::Map<String, Value>, InvocationError> {
    if raw.len() > MAX_FRAME {
        return Err(InvocationError::Frame);
    }
    check_json_depth(raw).map_err(|_| InvocationError::Frame)?;
    decode_object(raw, MAX_FRAME).map_err(|_| InvocationError::Frame)
}

impl ProviderInvocation {
    pub fn decode(raw: &[u8], traceparent: Option<&str>) -> Result<Self, InvocationError> {
        let mut fields = frame(raw)?;
        if fields.len() != 9 || fields.remove("version") != Some(Value::from(1)) {
            return Err(InvocationError::Frame);
        }
        let string = |fields: &mut serde_json::Map<String, Value>, key| match fields.remove(key) {
            Some(Value::String(value)) => Ok(value),
            _ => Err(InvocationError::Frame),
        };
        let counter = |fields: &mut serde_json::Map<String, Value>, key, limit| {
            fields
                .remove(key)
                .and_then(|value| value.as_i64())
                .filter(|n| (1..=limit).contains(n))
                .ok_or(InvocationError::Frame)
        };
        let request_id = string(&mut fields, "request_id")?
            .parse()
            .map_err(|_| InvocationError::Frame)?;
        let node = string(&mut fields, "node")?
            .parse()
            .map_err(|_| InvocationError::Frame)?;
        let installation = string(&mut fields, "installation")?
            .parse()
            .map_err(|_| InvocationError::Frame)?;
        let source = string(&mut fields, "source")?;
        let tool = string(&mut fields, "tool")?;
        if !ProviderManifest::valid_source_id(&source) || !name_is_valid(&tool, 1, 64) {
            return Err(InvocationError::Frame);
        }
        let epoch = counter(&mut fields, "epoch", 8192)?;
        let generation = counter(&mut fields, "generation", 256)?;
        let arguments = fields
            .remove("arguments")
            .filter(Value::is_object)
            .ok_or(InvocationError::Frame)?;
        let trace = traceparent
            .map(ProviderTraceContext::parse)
            .transpose()
            .map_err(|_| InvocationError::Trace)?;
        Ok(Self {
            request_id,
            node,
            installation,
            epoch,
            source,
            generation,
            tool,
            arguments,
            trace,
        })
    }
}

pub fn decode_invocation_result(raw: &[u8], request: RequestId) -> Result<Value, InvocationError> {
    let mut fields = frame(raw)?;
    if fields.len() != 3 || fields.remove("version") != Some(Value::from(1)) {
        return Err(InvocationError::Frame);
    }
    let id = fields
        .remove("request_id")
        .and_then(|value| value.as_str().and_then(|s| s.parse::<RequestId>().ok()));
    if id != Some(request) {
        return Err(InvocationError::Correlation);
    }
    fields
        .remove("result")
        .filter(Value::is_object)
        .ok_or(InvocationError::Frame)
}
