//! One legacy frame within an already authenticated forced-command session.
//! The embedding service supplies the installation identity and job backend.
use remote_protocol::{
    LEGACY_MAX_REQUEST_BYTES, LegacyOperation, LegacyRequest, NodeId, NodeObservation, NodeReply,
    ProtocolError, RequestId,
};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};

#[derive(Debug)]
pub enum ReceiveError {
    Identity,
    Wire(ProtocolError),
    Unsupported,
    Backend,
    Io(io::Error),
}

/// Node-owned job boundary. Before any side effect, atomically bind each
/// submit ID to the original exact command and profile. Return prior
/// evidence for a duplicate and reject changed bindings. Result and cancel
/// must correlate node, ID and exact profile in the same store. Cancel must
/// be idempotent and accurately separate intent from a terminal observation.
/// Return an error if authoritative evidence is unavailable.
pub trait LegacyExecutionBackend {
    type Error;
    fn dispatch(&mut self, request: &LegacyRequest) -> Result<NodeObservation, Self::Error>;
}

/// Construct only from protected local configuration. The caller must
/// ensure the SSH forced command and standard streams belong to the
/// enrolled gateway. The public request provides no identity credentials.
pub struct ExecutionReceiver {
    node: NodeId,
    account_uid: u32,
}

impl ExecutionReceiver {
    pub fn new(node: NodeId, account_uid: u32) -> Result<Self, ReceiveError> {
        if account_uid == 0
            || !node.as_str().strip_prefix("gway-").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
            })
        {
            return Err(ReceiveError::Identity);
        }
        Ok(Self { node, account_uid })
    }

    /// Read a single EOF-delimited frame and emit one correlated JSON reply.
    /// The embedding session owns the I/O deadline and process lifecycle.
    pub fn serve(
        &self,
        input: impl Read,
        output: impl Write,
        backend: &mut impl LegacyExecutionBackend,
    ) -> Result<(), ReceiveError> {
        if rustix::process::geteuid().as_raw() != self.account_uid {
            return Err(ReceiveError::Identity);
        }
        self.serve_authenticated(input, output, backend)
    }

    /// Accept one local handoff from the dedicated forced-command UID. The
    /// installation restricts that OS account to the enrolled gateway key.
    pub fn serve_broker(
        &self,
        stream: std::os::unix::net::UnixStream,
        backend: &mut impl LegacyExecutionBackend,
    ) -> Result<(), ReceiveError> {
        use rustix::{net::sockopt::socket_peercred, process::geteuid};
        if !geteuid().is_root()
            || socket_peercred(&stream)
                .map_err(|error| ReceiveError::Io(error.into()))?
                .uid
                .as_raw()
                != self.account_uid
        {
            return Err(ReceiveError::Identity);
        }
        let stream = handoff::TimedStream::new(&stream);
        self.serve_authenticated(stream, stream, backend)
    }

    fn serve_authenticated(
        &self,
        input: impl Read,
        mut output: impl Write,
        backend: &mut impl LegacyExecutionBackend,
    ) -> Result<(), ReceiveError> {
        let mut raw = Vec::new();
        input
            .take(LEGACY_MAX_REQUEST_BYTES as u64 + 1)
            .read_to_end(&mut raw)
            .map_err(ReceiveError::Io)?;
        let request = LegacyRequest::decode(&raw).map_err(ReceiveError::Wire)?;
        if request.node() != &self.node || reserved_probe(&self.node, request.request_id()) {
            return Err(ReceiveError::Identity);
        }
        if matches!(
            request.operation(),
            LegacyOperation::Limits | LegacyOperation::RuntimeProfiles
        ) {
            return Err(ReceiveError::Unsupported);
        }
        let observation = backend
            .dispatch(&request)
            .map_err(|_| ReceiveError::Backend)?;
        let reply = NodeReply::encode_for(&request, &observation).map_err(ReceiveError::Wire)?;
        output
            .write_all(&reply)
            .and_then(|()| output.flush())
            .map_err(ReceiveError::Io)
    }
}

// Preserve the pinned Python periodic-health ID namespace on managed nodes.
fn reserved_probe(node: &NodeId, id: RequestId) -> bool {
    let bytes = id.as_bytes();
    let mut slot = [0; 8];
    slot[2..].copy_from_slice(&bytes[..6]);
    let hash = Sha256::digest(format!(
        "gway-periodic-health-v1:{}:{}",
        node.as_str(),
        u64::from_be_bytes(slot)
    ));
    bytes[6..] == hash[..10]
}

mod durable;
pub use durable::{DurableExecutionBackend, DurableExecutionError};

mod linux;
pub use linux::{LinuxCanaryBackend, LinuxProfilePolicy};

mod handoff;
pub use handoff::relay_broker;
