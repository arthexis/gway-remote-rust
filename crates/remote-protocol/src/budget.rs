//! Distinct execution units and valid negotiated legacy profile bindings.
use crate::ProtocolError;
use serde::Serialize;
use std::num::NonZeroU32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct Seconds(NonZeroU32);

impl Seconds {
    pub const fn new(value: u32) -> Result<Self, ProtocolError> {
        match NonZeroU32::new(value) {
            Some(value) => Ok(Self(value)),
            None => Err(ProtocolError::InvalidBudget),
        }
    }
    pub const fn get(self) -> u32 {
        self.0.get()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct Mebibytes(NonZeroU32);

impl Mebibytes {
    pub const fn new(value: u32) -> Result<Self, ProtocolError> {
        match NonZeroU32::new(value) {
            Some(value) => Ok(Self(value)),
            None => Err(ProtocolError::InvalidBudget),
        }
    }
    pub const fn get(self) -> u32 {
        self.0.get()
    }
    pub const fn bytes(self) -> Bytes {
        Bytes(self.get() as u64 * (1 << 20))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct Bytes(u64);

impl Bytes {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub const fn get(self) -> u64 {
        self.0
    }
}

pub const LEGACY_RUNTIME_SECONDS: u32 = 60;
pub const LEGACY_MEMORY_BYTES: Bytes = Bytes::new(128 * 2_u64.pow(20));

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionProfile {
    Standard,
    Extended,
}

impl ExecutionProfile {
    pub const fn runtime_seconds(self) -> u32 {
        match self {
            Self::Standard => 300,
            Self::Extended => 900,
        }
    }
    pub const fn slot_cost(self) -> u8 {
        match self {
            Self::Standard => 2,
            Self::Extended => 3,
        }
    }
    pub const fn memory_bytes(self) -> Bytes {
        match self {
            Self::Standard => Bytes::new(512 * 2_u64.pow(20)),
            Self::Extended => Bytes::new(1024 * 2_u64.pow(20)),
        }
    }
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Extended => "extended",
        }
    }
    pub fn from_runtime(seconds: u64) -> Result<Self, ProtocolError> {
        match seconds {
            300 => Ok(Self::Standard),
            900 => Ok(Self::Extended),
            _ => Err(ProtocolError::InvalidProfile),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileWireVersion {
    RuntimeOnly,
    RuntimeAndMemory,
}

impl ProfileWireVersion {
    pub const fn number(self) -> u8 {
        match self {
            Self::RuntimeOnly => 2,
            Self::RuntimeAndMemory => 3,
        }
    }
}

/// Only valid profile/version/memory combinations can be represented.
/// Profile selection and admission are decisions of the authenticated runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfileBinding {
    profile: ExecutionProfile,
    version: ProfileWireVersion,
}

impl ProfileBinding {
    pub const fn new(profile: ExecutionProfile, version: ProfileWireVersion) -> Self {
        Self { profile, version }
    }
    pub fn from_wire(
        seconds: u64,
        version: u64,
        memory: Option<u64>,
    ) -> Result<Self, ProtocolError> {
        let profile = ExecutionProfile::from_runtime(seconds)?;
        let version = match (version, memory) {
            (2, None) => ProfileWireVersion::RuntimeOnly,
            (3, Some(bytes)) if bytes == profile.memory_bytes().get() => {
                ProfileWireVersion::RuntimeAndMemory
            }
            _ => return Err(ProtocolError::InvalidProfile),
        };
        Ok(Self::new(profile, version))
    }
    pub const fn profile(self) -> ExecutionProfile {
        self.profile
    }
    pub const fn version(self) -> ProfileWireVersion {
        self.version
    }
    pub const fn runtime_seconds(self) -> u32 {
        self.profile.runtime_seconds()
    }
    pub const fn memory_bytes(self) -> Bytes {
        match self.version {
            ProfileWireVersion::RuntimeOnly => LEGACY_MEMORY_BYTES,
            ProfileWireVersion::RuntimeAndMemory => self.profile.memory_bytes(),
        }
    }
}
