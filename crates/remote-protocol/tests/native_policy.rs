use remote_protocol::{
    AutoMinima, BudgetRequest, ExecutionProfile, GatewayExecArgs, LegacyBudgetBinding, Mebibytes,
    ProfileBinding, ProfileWireVersion, ProtocolError, Seconds, UNIFIED_BUDGET_POLICY_VERSION,
    UnifiedBudgetRequest as Request, UnifiedProfile,
};

fn auto(seconds: u32, mib: u32) -> Result<Request, ProtocolError> {
    AutoMinima::new(Seconds::new(seconds)?, Mebibytes::new(mib)?).map(Request::Auto)
}

#[test]
fn policy_one_defaults_and_exact_auto_reservations() {
    use UnifiedProfile::{Extended, Standard};
    assert_eq!(UNIFIED_BUDGET_POLICY_VERSION, 1);
    assert_eq!(Request::default(), Request::Standard);
    for (request, profile, seconds, memory, slots) in [
        (Request::default(), Standard, 60, 128, 1),
        (Request::Extended, Extended, 300, 512, 2),
        (auto(1, 1).unwrap(), Standard, 60, 128, 1),
        (auto(60, 128).unwrap(), Standard, 60, 128, 1),
        (auto(61, 1).unwrap(), Extended, 61, 128, 2),
        (auto(1, 129).unwrap(), Extended, 60, 129, 2),
        (auto(240, 256).unwrap(), Extended, 240, 256, 2),
        (auto(300, 512).unwrap(), Extended, 300, 512, 2),
        (auto(301, 128).unwrap(), Extended, 301, 128, 3),
        (auto(60, 513).unwrap(), Extended, 60, 513, 3),
        (auto(900, 1024).unwrap(), Extended, 900, 1024, 3),
    ] {
        let actual = request.resolve();
        assert_eq!(
            (
                actual.profile(),
                actual.runtime().get(),
                actual.memory().get(),
                actual.slot_cost()
            ),
            (profile, seconds, memory, slots),
            "{request:?}"
        );
    }
}

#[test]
fn either_invalid_dimension_rejects_the_request() {
    for (seconds, mib) in [
        (0, 1),
        (1, 0),
        (901, 1),
        (1, 1025),
        (u32::MAX, 128),
        (60, u32::MAX),
    ] {
        assert_eq!(auto(seconds, mib), Err(ProtocolError::InvalidBudget));
    }
}

#[test]
fn native_receipts_must_match_even_within_the_same_slot_tier() {
    let request = auto(240, 256).unwrap();
    for other in [
        Request::Standard,
        Request::Extended,
        auto(241, 256).unwrap(),
        auto(240, 257).unwrap(),
        auto(240, 255).unwrap(),
        auto(239, 256).unwrap(),
    ] {
        assert!(!request.accepts_native_budget(other.resolve()));
        assert!(!other.accepts_native_budget(request.resolve()));
    }
    assert!(Request::Extended.accepts_native_budget(auto(300, 512).unwrap().resolve()));
    assert!(Request::Standard.accepts_native_budget(auto(1, 128).unwrap().resolve()));
}

#[test]
fn only_compatible_legacy_candidates_are_listed_in_preference_order() {
    use ExecutionProfile::{Extended, Standard};
    use LegacyBudgetBinding::{Ordinary, Profile};
    use ProfileWireVersion::{RuntimeAndMemory, RuntimeOnly};
    let s2 = Profile(ProfileBinding::new(Standard, RuntimeOnly));
    let s3 = Profile(ProfileBinding::new(Standard, RuntimeAndMemory));
    let e2 = Profile(ProfileBinding::new(Extended, RuntimeOnly));
    let e3 = Profile(ProfileBinding::new(Extended, RuntimeAndMemory));
    for (request, expected) in [
        (Request::Standard, vec![Ordinary]),
        (auto(60, 128).unwrap(), vec![Ordinary]),
        (auto(61, 128).unwrap(), vec![s2, s3, e2, e3]),
        (auto(300, 128).unwrap(), vec![s2, s3, e2, e3]),
        (auto(60, 129).unwrap(), vec![s3, e3]),
        (Request::Extended, vec![s3, e3]),
        (auto(301, 128).unwrap(), vec![e2, e3]),
        (auto(900, 128).unwrap(), vec![e2, e3]),
        (auto(301, 129).unwrap(), vec![e3]),
        (auto(60, 513).unwrap(), vec![e3]),
        (auto(900, 1024).unwrap(), vec![e3]),
    ] {
        let budget = request.resolve();
        assert_eq!(budget.legacy_candidates(), expected, "{request:?}");
        for candidate in [Ordinary, s2, s3, e2, e3] {
            assert_eq!(
                budget.accepts_legacy_binding(candidate),
                expected.contains(&candidate)
            );
        }
    }
}

#[test]
fn legacy_standard_keeps_its_wire_meaning_and_native_policy_is_opt_in() {
    let raw = br#"{"node":"gway-999","request_id":"0123456789abcdef0123456789abcdef","command":"fixture","profile":"standard"}"#;
    let legacy = GatewayExecArgs::decode(raw).unwrap().budget();
    assert_eq!(legacy, BudgetRequest::Explicit(ExecutionProfile::Standard));
    assert!(!legacy.accepts_binding(None));
    let native = Request::Standard.resolve();
    assert_eq!(native.profile().wire_name(), "standard");
    for (version, mib) in [
        (ProfileWireVersion::RuntimeOnly, 128),
        (ProfileWireVersion::RuntimeAndMemory, 512),
    ] {
        let binding = ProfileBinding::new(ExecutionProfile::Standard, version);
        assert!(legacy.accepts_binding(Some(binding)));
        assert_eq!(binding.runtime_seconds(), 300);
        assert_eq!(binding.memory_bytes().get(), mib * 1024 * 1024);
        assert!(!native.accepts_legacy_binding(LegacyBudgetBinding::Profile(binding)));
    }
}
