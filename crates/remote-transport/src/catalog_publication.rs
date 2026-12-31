//! Offline adapter over a dedicated authenticated, bounded catalog message.
use remote_auth::AuthenticatedNodeCall;
use remote_ledger::{CatalogError, CatalogProjection, ProjectionChange, ProjectionError};
use remote_protocol::{MAX_CATALOG_BYTES, RequestId};
use std::{
    io::{Read, Write},
    num::NonZeroU64,
    path::Path,
};

/// Write a complete public snapshot. A failed write is safe to retry from a
/// new read-only snapshot. No provider subprocess participates.
pub fn publish_catalog(
    ledger: &Path,
    limit: NonZeroU64,
    mut output: impl Write,
) -> Result<i64, CatalogError> {
    let snapshot = remote_ledger::provider_publication(ledger, limit)?;
    output
        .write_all(snapshot.canonical_bytes())
        .map_err(|_| remote_ledger::LedgerError::Storage)?;
    Ok(snapshot.epoch())
}

/// The caller supplies a deadline-bounded message reader from the existing
/// peer-authenticated transport. EOF delimits one complete message.
pub fn receive_catalog(
    projection: &mut CatalogProjection,
    peer: &AuthenticatedNodeCall,
    pin: RequestId,
    input: impl Read,
    traceparent: Option<&str>,
) -> Result<ProjectionChange, ProjectionError> {
    let mut body = Vec::new();
    input
        .take(MAX_CATALOG_BYTES as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|_| remote_ledger::LedgerError::Storage)?;
    projection.receive(peer, pin, &body, traceparent)
}
