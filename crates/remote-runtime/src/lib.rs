//! Platform process lifecycle primitives for the trusted node runtime.
#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
pub mod linux;
