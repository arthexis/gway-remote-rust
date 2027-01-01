//! Laboratory invocation boundary. No process or remote dispatch is provided.
use remote_auth::{AuthenticatedNodeCall, NodeIntent};
use remote_ledger::{CatalogProjection, WriterSession};
use remote_protocol::{
    InvocationError, ProviderInvocation, ProviderScope, ProviderTool, RequestId,
    decode_invocation_result,
};
use serde_json::Value;
use std::time::{Duration, Instant};

const MAX_LAB_TIME: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvocationFailure {
    Deadline,
    Route,
    Catalog,
    Scope,
    Arguments,
    ProviderUnavailable,
    Response,
    Correlation,
}

impl InvocationFailure {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Deadline => "provider_call_deadline",
            Self::Route => "provider_call_route",
            Self::Catalog => "provider_call_catalog",
            Self::Scope => "provider_call_scope",
            Self::Arguments => "provider_call_arguments",
            Self::ProviderUnavailable => "provider_call_unavailable",
            Self::Response => "provider_call_response",
            Self::Correlation => "provider_call_correlation",
        }
    }
}

pub enum InvocationReceipt {
    Rejected {
        request_id: RequestId,
        reason: InvocationFailure,
    },
    Uncertain {
        request_id: RequestId,
        reason: InvocationFailure,
    },
    Completed {
        request_id: RequestId,
        result: Value,
    },
}

/// Single-use validation token. Borrowing the sole writer prevents local
/// registration or withdrawal until this laboratory exchange is finished.
pub struct PreparedProviderCall<'a> {
    request: ProviderInvocation,
    declaration: ProviderTool,
    deadline: Instant,
    _writer: &'a mut WriterSession,
}

pub fn prepare_provider_call<'a>(
    projection: &CatalogProjection,
    writer: &'a mut WriterSession,
    call: &AuthenticatedNodeCall,
    pin: RequestId,
    raw: &[u8],
    traceparent: Option<&str>,
    deadline: Instant,
) -> Result<Result<PreparedProviderCall<'a>, InvocationReceipt>, InvocationError> {
    let request = ProviderInvocation::decode(raw, traceparent)?;
    let reject = |reason| {
        Ok(Err(InvocationReceipt::Rejected {
            request_id: request.request_id,
            reason,
        }))
    };
    let now = Instant::now();
    if deadline <= now || deadline.duration_since(now) > MAX_LAB_TIME {
        return reject(InvocationFailure::Deadline);
    }
    if call.route().endpoint().node() != &request.node
        || pin != request.installation
        || pin != writer.ledger_id()
    {
        return reject(InvocationFailure::Route);
    }
    let Ok(Some(projected)) = projection.for_invocation(call, pin) else {
        return reject(InvocationFailure::Catalog);
    };
    let Ok(local) = writer.invocation_catalog() else {
        return reject(InvocationFailure::Catalog);
    };
    if projected.canonical_bytes() != local.canonical_bytes() {
        return reject(InvocationFailure::Catalog);
    }
    let Some(declaration) = local.invocation_tool(&request) else {
        return reject(InvocationFailure::Catalog);
    };
    let expected = match declaration.required_scope() {
        ProviderScope::Read => NodeIntent::ProviderRead,
        ProviderScope::Execute => NodeIntent::ProviderExecute,
    };
    if call.route().intent() != expected {
        return reject(InvocationFailure::Scope);
    }
    if !declaration.input_schema().accepts(&request.arguments) {
        return reject(InvocationFailure::Arguments);
    }
    if Instant::now() >= deadline {
        return reject(InvocationFailure::Deadline);
    }
    Ok(Ok(PreparedProviderCall {
        request,
        declaration,
        deadline,
        _writer: writer,
    }))
}

impl PreparedProviderCall<'_> {
    /// The lab callback must be synchronous, cooperative and local. A late
    /// return is uncertain, and this method never re-invokes the callback.
    pub fn call_simulated(
        self,
        invoke: impl FnOnce(&ProviderInvocation, Instant) -> Option<Vec<u8>>,
    ) -> InvocationReceipt {
        let id = self.request.request_id;
        if Instant::now() >= self.deadline {
            return InvocationReceipt::Rejected {
                request_id: id,
                reason: InvocationFailure::Deadline,
            };
        }
        let uncertain = |reason| InvocationReceipt::Uncertain {
            request_id: id,
            reason,
        };
        let raw = invoke(&self.request, self.deadline);
        if Instant::now() >= self.deadline {
            return uncertain(InvocationFailure::Deadline);
        }
        let Some(raw) = raw else {
            return uncertain(InvocationFailure::ProviderUnavailable);
        };
        match decode_invocation_result(&raw, id) {
            Ok(result)
                if self
                    .declaration
                    .output_schema()
                    .is_none_or(|schema| schema.accepts(&result)) =>
            {
                if Instant::now() >= self.deadline {
                    return uncertain(InvocationFailure::Deadline);
                }
                InvocationReceipt::Completed {
                    request_id: id,
                    result,
                }
            }
            Err(InvocationError::Correlation) => uncertain(InvocationFailure::Correlation),
            _ => uncertain(InvocationFailure::Response),
        }
    }
}
