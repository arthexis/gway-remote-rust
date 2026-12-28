//! Correlated observational capability replies. Not a grant, reservation,
//! policy override, or substitute for current authenticated admission.
use crate::legacy::decode_object;
use crate::{
    Bytes, ExecutionProfile, LEGACY_MEMORY_BYTES, LegacyOperation, LegacyRequest,
    MAX_LEGACY_REPLY_BYTES, NodeId, ProtocolError, RequestId,
};
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotCosts {
    pub legacy: u8,
    pub standard: u8,
    pub extended: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfileOffer {
    profile: ExecutionProfile,
    memory: Option<Bytes>,
}
impl ProfileOffer {
    pub const fn profile(self) -> ExecutionProfile {
        self.profile
    }
    pub const fn runtime_seconds(self) -> u32 {
        self.profile.runtime_seconds()
    }
    /// Larger memory is explicitly advertised only by profile wire v3.
    pub const fn advertised_memory(self) -> Option<Bytes> {
        self.memory
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryProfileOffers {
    pub slot_capacity: u8,
    pub slot_costs: SlotCosts,
    pub memory_capacity: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapabilityObservation {
    Limits {
        concurrent_jobs_per_node: u8,
    },
    RuntimeProfiles {
        concurrent_jobs_per_node: u8,
        profiles: Vec<ProfileOffer>,
        memory: Option<MemoryProfileOffers>,
    },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityReply {
    node: NodeId,
    request_id: RequestId,
    observation: CapabilityObservation,
}
impl CapabilityReply {
    pub fn node(&self) -> &NodeId {
        &self.node
    }
    pub const fn request_id(&self) -> RequestId {
        self.request_id
    }
    pub fn observation(&self) -> &CapabilityObservation {
        &self.observation
    }

    pub fn decode_for(request: &LegacyRequest, raw: &[u8]) -> Result<Self, ProtocolError> {
        let mut fields = decode_object(raw, MAX_LEGACY_REPLY_BYTES)?;
        let node: NodeId = string(&mut fields, "node")?.parse()?;
        let request_id: RequestId = string(&mut fields, "request_id")?.parse()?;
        if &node != request.node() || request_id != request.request_id() {
            return Err(ProtocolError::MismatchedReceipt);
        }
        let slots = slot(&mut fields, "concurrent_jobs_per_node")?;
        let observation = match request.operation() {
            LegacyOperation::Limits => CapabilityObservation::Limits {
                concurrent_jobs_per_node: slots,
            },
            LegacyOperation::RuntimeProfiles => parse_profiles(&mut fields, slots)?,
            _ => return Err(ProtocolError::UnsupportedOperation),
        };
        if !fields.is_empty() {
            return Err(ProtocolError::InvalidCapabilities);
        }
        Ok(Self {
            node,
            request_id,
            observation,
        })
    }
}
fn parse_profiles(
    fields: &mut Map<String, Value>,
    slots: u8,
) -> Result<CapabilityObservation, ProtocolError> {
    if integer(fields, "profile_version")? != 2 {
        return Err(ProtocolError::InvalidProfile);
    }
    let mut profiles = object(fields, "profiles")?;
    let mut offers = Vec::new();
    // Preserve deterministic standard/extended ordering.
    for profile in [ExecutionProfile::Standard, ExecutionProfile::Extended] {
        if let Some(runtime) = profiles.remove(profile.wire_name()) {
            if runtime.as_u64() != Some(u64::from(profile.runtime_seconds())) {
                return Err(ProtocolError::InvalidProfile);
            }
            if profile.slot_cost() > slots {
                return Err(ProtocolError::InvalidCapabilities);
            }
            offers.push(ProfileOffer {
                profile,
                memory: None,
            });
        }
    }
    if !profiles.is_empty() {
        return Err(ProtocolError::InvalidProfile);
    }
    const V3_FIELDS: [&str; 5] = [
        "memory_profile_version",
        "profile_slot_costs",
        "slot_capacity",
        "memory_capacity_bytes",
        "profile_memory_bytes",
    ];
    let memory = if V3_FIELDS.iter().any(|k| fields.contains_key(*k)) {
        if integer(fields, "memory_profile_version")? != 3 {
            return Err(ProtocolError::InvalidProfile);
        }
        let slot_capacity = slot(fields, "slot_capacity")?;
        if slot_capacity != slots {
            return Err(ProtocolError::InvalidCapabilities);
        }
        let mut costs = object(fields, "profile_slot_costs")?;
        let slot_costs = SlotCosts {
            legacy: slot(&mut costs, "default")?,
            standard: slot(&mut costs, "standard")?,
            extended: slot(&mut costs, "extended")?,
        };
        if !costs.is_empty()
            || slot_costs
                != (SlotCosts {
                    legacy: 1,
                    standard: ExecutionProfile::Standard.slot_cost(),
                    extended: ExecutionProfile::Extended.slot_cost(),
                })
        {
            return Err(ProtocolError::InvalidCapabilities);
        }
        let memory_capacity = Bytes::new(integer(fields, "memory_capacity_bytes")?);
        if memory_capacity.get() > 2 * (1_u64 << 30) {
            return Err(ProtocolError::InvalidCapabilities);
        }
        let mut profile_memory = object(fields, "profile_memory_bytes")?;
        for offer in &mut offers {
            if let Some(value) = profile_memory.remove(offer.profile.wire_name()) {
                let memory = offer.profile.memory_bytes();
                // Runtime-only offers may lack memory negotiation. When
                // memory is advertised, keep the legacy worker's reserved
                // default-job headroom if another weighted slot remains.
                let headroom = if offer.profile.slot_cost() < slot_capacity {
                    LEGACY_MEMORY_BYTES.get()
                } else {
                    0
                };
                if value.as_u64() != Some(memory.get())
                    || memory.get() + headroom > memory_capacity.get()
                {
                    return Err(ProtocolError::InvalidCapabilities);
                }
                offer.memory = Some(memory);
            }
        }
        if !profile_memory.is_empty() {
            return Err(ProtocolError::InvalidCapabilities);
        }
        Some(MemoryProfileOffers {
            slot_capacity,
            slot_costs,
            memory_capacity,
        })
    } else {
        None
    };
    Ok(CapabilityObservation::RuntimeProfiles {
        concurrent_jobs_per_node: slots,
        profiles: offers,
        memory,
    })
}
fn string(fields: &mut Map<String, Value>, key: &str) -> Result<String, ProtocolError> {
    match fields.remove(key) {
        Some(Value::String(s)) => Ok(s),
        _ => Err(ProtocolError::InvalidCapabilities),
    }
}
fn integer(fields: &mut Map<String, Value>, key: &str) -> Result<u64, ProtocolError> {
    fields
        .remove(key)
        .and_then(|v| v.as_u64())
        .ok_or(ProtocolError::InvalidCapabilities)
}
fn slot(fields: &mut Map<String, Value>, key: &str) -> Result<u8, ProtocolError> {
    let count = integer(fields, key)?;
    if (1..=8).contains(&count) {
        Ok(count as u8)
    } else {
        Err(ProtocolError::InvalidCapabilities)
    }
}
fn object(fields: &mut Map<String, Value>, key: &str) -> Result<Map<String, Value>, ProtocolError> {
    match fields.remove(key) {
        Some(Value::Object(map)) => Ok(map),
        _ => Err(ProtocolError::InvalidCapabilities),
    }
}
