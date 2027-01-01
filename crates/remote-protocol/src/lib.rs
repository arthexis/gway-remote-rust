//! Shared, I/O-free wire contracts for GWay Remote.
//!
//! OS randomness is only used when generating a fresh request ID. No network,
//! shell, job ledger or provider logic is part of this crate.
#![forbid(unsafe_code)]

mod bootstrap;
mod budget;
mod capabilities;
mod deployment;
mod error;
mod execution_context;
mod gateway;
mod gateway_receipt;
mod ids;
mod legacy;
mod provider;
mod receipt;
mod unified_budget;

pub use bootstrap::{
    BootstrapArchitecture, BootstrapManifest, BootstrapObservation, BootstrapRefusal,
    BootstrapTarget, MAX_BOOTSTRAP_MANIFEST_BYTES, RUST_REMOTE_ONLY_RECIPE,
    RemoteOnlyLabQualification, qualify_remote_only,
};
pub use budget::{
    Bytes, ExecutionProfile, LEGACY_MEMORY_BYTES, LEGACY_RUNTIME_SECONDS, Mebibytes,
    ProfileBinding, ProfileWireVersion, Seconds,
};
pub use capabilities::{
    CapabilityObservation, CapabilityReply, MemoryProfileOffers, ProfileOffer, SlotCosts,
};
pub use deployment::{
    DEPLOYMENT_SCHEMA_VERSION, DeployOperation, DeployReceiptRef, DeployRevision,
    LocalDeployRequest, MAX_DEPLOYMENT_REQUEST_BYTES, RepositoryId, RoutedDeployRequest,
};
pub use error::ProtocolError;
pub use execution_context::{ExecutionContext, WorkingDirectory, WorkingDirectoryStyle};
pub use gateway::{AutoMinima, BudgetCandidate, BudgetRequest, GatewayExecArgs, WaitSeconds};
pub use gateway_receipt::{
    GatewayCancelArgs, GatewayCancelObservation, GatewayJobBinding, GatewayRejection,
    GatewayResultArgs, GatewayResultObservation, GatewayStartObservation, GatewayStartReceipt,
    LedgerObservation,
};
pub use ids::{CommitSha, NodeId, RequestId, Sha256Digest};
pub use legacy::{
    LegacyCursor, LegacyOperation, LegacyRequest, MAX_COMMAND_BYTES, MAX_LEGACY_CURSOR,
    ShellCommand,
};

pub use provider::{
    CatalogSnapshot, CatalogWireError, InvocationError, MAX_CATALOG_BYTES, MAX_MANIFEST_BYTES,
    ManifestError, ProviderInvocation, ProviderManifest, ProviderSchema, ProviderScope,
    ProviderTool, ProviderTraceContext, SchemaType, StdioTransport, decode_invocation_result,
};
pub use unified_budget::{
    LegacyBudgetBinding, UNIFIED_BUDGET_POLICY_VERSION, UnifiedBudget, UnifiedBudgetRequest,
    UnifiedProfile,
};

pub use receipt::{
    ActiveState, CancelObservation, JobState, MAX_LEGACY_OUTPUT_CHUNK_BYTES,
    MAX_LEGACY_REPLY_BYTES, NodeObservation, NodeReply, OutputChunk, Progress, ReceiptIdentity,
    ResultObservation, StartObservation, StartRejection, TerminalState, Timestamp,
};

/// Largest complete request body the legacy Linux receiver admits, in bytes.
///
/// Frame bounds are a transport property, not an execution deadline or
/// authorization decision.
pub const LEGACY_MAX_REQUEST_BYTES: usize = 65_536;
