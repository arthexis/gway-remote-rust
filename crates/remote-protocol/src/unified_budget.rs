//! Native two-profile policy, intentionally separate from the deployed legacy
//! gateway/wire contract. A candidate is a capacity requirement, not admission.
//! A caller/transport must explicitly negotiate this policy version before use.

use crate::{AutoMinima, ExecutionProfile, Mebibytes, ProfileBinding, ProfileWireVersion, Seconds};

/// New policy namespace; this number is not a legacy frame/profile version.
/// Existing gateway arguments keep their old meanings until negotiation.
pub const UNIFIED_BUDGET_POLICY_VERSION: u8 = 1;

const fn seconds(value: u32) -> Seconds {
    match Seconds::new(value) {
        Ok(value) => value,
        Err(_) => panic!("invalid policy runtime constant"),
    }
}
const fn mib(value: u32) -> Mebibytes {
    match Mebibytes::new(value) {
        Ok(value) => value,
        Err(_) => panic!("invalid policy memory constant"),
    }
}
const STANDARD_RUNTIME: Seconds = seconds(60);
const STANDARD_MEMORY: Mebibytes = mib(128);
const EXTENDED_DEFAULT_RUNTIME: Seconds = seconds(300);
const EXTENDED_DEFAULT_MEMORY: Mebibytes = mib(512);

/// A selected native profile. Auto is deliberately not a profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnifiedProfile {
    Standard,
    Extended,
}
impl UnifiedProfile {
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Extended => "extended",
        }
    }
}

/// Only the policy can construct a concrete native budget. Its effective
/// values, including the weighted slot cost, must be stored with any receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnifiedBudget {
    profile: UnifiedProfile,
    runtime: Seconds,
    memory: Mebibytes,
}
impl UnifiedBudget {
    pub const fn profile(self) -> UnifiedProfile {
        self.profile
    }
    pub const fn runtime(self) -> Seconds {
        self.runtime
    }
    pub const fn memory(self) -> Mebibytes {
        self.memory
    }
    pub const fn slot_cost(self) -> u8 {
        match self.profile {
            UnifiedProfile::Standard => 1,
            UnifiedProfile::Extended
                if self.runtime.get() <= EXTENDED_DEFAULT_RUNTIME.get()
                    && self.memory.get() <= EXTENDED_DEFAULT_MEMORY.get() =>
            {
                2
            }
            UnifiedProfile::Extended => 3,
        }
    }

    /// Ordered compatible legacy bindings. Filtering by a verified peer offer
    /// and live available capacity belongs to admission. Legacy v2 always has
    /// 128 MiB, not the v3 profile's advertised memory. A larger legacy binding
    /// may be selected only before dispatch; record its actual effective
    /// runtime, memory and slot cost rather than this native minimum.
    pub fn legacy_candidates(self) -> Vec<LegacyBudgetBinding> {
        if self.profile == UnifiedProfile::Standard {
            return vec![LegacyBudgetBinding::Ordinary];
        }
        [ExecutionProfile::Standard, ExecutionProfile::Extended]
            .into_iter()
            .flat_map(|profile| {
                [
                    ProfileWireVersion::RuntimeOnly,
                    ProfileWireVersion::RuntimeAndMemory,
                ]
                .map(|version| ProfileBinding::new(profile, version))
            })
            .filter(|binding| {
                binding.runtime_seconds() >= self.runtime.get()
                    && binding.memory_bytes() >= self.memory.bytes()
            })
            .map(LegacyBudgetBinding::Profile)
            .collect()
    }

    pub fn accepts_legacy_binding(self, binding: LegacyBudgetBinding) -> bool {
        self.legacy_candidates().contains(&binding)
    }
}

/// A concrete choice for an existing legacy receiver. None of these choices
/// changes the semantics of the legacy public gateway or receipt codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyBudgetBinding {
    Ordinary,
    Profile(ProfileBinding),
}

/// An explicit native Standard is the inexpensive default. Explicit Extended
/// reserves the conventional 300 s / 512 MiB. Auto requests both positive
/// minima (bounded by AutoMinima to 900 s / 1024 MiB) and selects the smallest
/// native reservation, with the ordinary standard floor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnifiedBudgetRequest {
    #[default]
    Standard,
    Extended,
    Auto(AutoMinima),
}
impl UnifiedBudgetRequest {
    pub const fn resolve(self) -> UnifiedBudget {
        match self {
            Self::Standard => UnifiedBudget {
                profile: UnifiedProfile::Standard,
                runtime: STANDARD_RUNTIME,
                memory: STANDARD_MEMORY,
            },
            Self::Extended => UnifiedBudget {
                profile: UnifiedProfile::Extended,
                runtime: EXTENDED_DEFAULT_RUNTIME,
                memory: EXTENDED_DEFAULT_MEMORY,
            },
            Self::Auto(minimum) => {
                let runtime = if minimum.runtime().get() > STANDARD_RUNTIME.get() {
                    minimum.runtime()
                } else {
                    STANDARD_RUNTIME
                };
                let memory = if minimum.memory().get() > STANDARD_MEMORY.get() {
                    minimum.memory()
                } else {
                    STANDARD_MEMORY
                };
                UnifiedBudget {
                    profile: if runtime.get() == STANDARD_RUNTIME.get()
                        && memory.get() == STANDARD_MEMORY.get()
                    {
                        UnifiedProfile::Standard
                    } else {
                        UnifiedProfile::Extended
                    },
                    runtime,
                    memory,
                }
            }
        }
    }

    /// For native admission, receipt values must match the selected policy
    /// exactly. There is no silent promotion or reinterpretation.
    pub fn accepts_native_budget(self, budget: UnifiedBudget) -> bool {
        self.resolve() == budget
    }
}
