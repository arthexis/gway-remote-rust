//! Shared, I/O-free wire contracts for GWay Remote.
//!
//! This initial crate records the legacy receiver frame boundary. Runtime,
//! identity, transport, providers and persistence belong to later crates.
#![forbid(unsafe_code)]

/// Largest complete request body the legacy Linux receiver admits, in bytes.
///
/// Frame bounds are a transport property, not an execution deadline or
/// authorization decision.
pub const LEGACY_MAX_REQUEST_BYTES: usize = 65_536;
