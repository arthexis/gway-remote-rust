use remote_auth::RequestKind;
use remote_ledger::{
    LedgerState, LegacyKindEvidence, LegacyProfileRow, LegacyProjectionError, LegacyRequestRow,
    WorkerEvidence, project_legacy_request,
};
use remote_protocol::{ProfileWireVersion, StartRejection, TerminalState};

const ORDINARY: &str = "  synthetic-legacy-π \"quoted\"\t\n ";
const DEPLOYMENT: &str =
    r#"deployment:["synthetic_app","0123456789abcdef0123456789abcdef01234567"]"#;
// The pinned Python _digest produced these vectors with the fields below.
const ORDINARY_DIGEST: &str = "c7c1d39d101c424e1b69002d4f906a822c7820e15175468d2efced3efa418526";
const STANDARD_DIGEST: &str = "09827532a20a0b2d631f42381d9119a4b6b648e5e7b9101f6189ad4fdbffd1f0";
const EXTENDED_DIGEST: &str = "8650c4ee16a9991c81385bf152cc10dcc22401bc9076a718fcd74c5741bb530f";
const DEPLOYMENT_DIGEST: &str = "9ce242f71541578fc4e57618743dc560a15fd78631c5d343715be4d4a8e1b5da";

fn row() -> LegacyRequestRow<'static> {
    LegacyRequestRow {
        request_id: "00000000000000000000000000000001",
        principal: "000000000000000000000001",
        node: "gway-99998765321",
        host_key_sha256: "abababababababababababababababababababababababababababababababab",
        command_sha256: ORDINARY_DIGEST,
        command: ORDINARY,
        created_at: "1969-12-31T23:59:59.999999+00:00",
        expires_at: "1970-01-01T05:30:00.123456+05:30",
        updated_at: "1969-12-31T20:00:00.000001-04:00",
        state: "reserved",
        profile: None,
        rejection: None,
        expiry: None,
        kind_evidence: LegacyKindEvidence::InferExecution,
    }
}

fn standard() -> LegacyProfileRow<'static> {
    LegacyProfileRow {
        name: "standard",
        seconds: 300,
        memory_max_bytes: 134_217_728,
        dispatch_allowed: 0,
    }
}

fn deployment(kind_evidence: LegacyKindEvidence) -> LegacyRequestRow<'static> {
    LegacyRequestRow {
        command: DEPLOYMENT,
        command_sha256: DEPLOYMENT_DIGEST,
        kind_evidence,
        ..row()
    }
}

#[test]
fn projects_exact_python_digests_and_original_identity_and_deadline() {
    for (profile, digest, kind, version) in [
        (None, ORDINARY_DIGEST, RequestKind::OrdinaryExecution, None),
        (
            Some(standard()),
            STANDARD_DIGEST,
            RequestKind::ProfiledExecution,
            Some(ProfileWireVersion::RuntimeOnly),
        ),
        (
            Some(LegacyProfileRow {
                name: "extended",
                seconds: 900,
                memory_max_bytes: 1_073_741_824,
                dispatch_allowed: 0,
            }),
            EXTENDED_DIGEST,
            RequestKind::ProfiledExecution,
            Some(ProfileWireVersion::RuntimeAndMemory),
        ),
    ] {
        let input = LegacyRequestRow {
            profile,
            command_sha256: digest,
            ..row()
        };
        let projected = project_legacy_request(input).unwrap();
        let binding = projected.binding();
        assert_eq!(binding.owner().request_id().to_string(), row().request_id);
        assert_eq!(binding.owner().principal().to_string(), row().principal);
        assert_eq!(binding.owner().node().as_str(), row().node);
        assert_eq!(
            binding.owner().host_key().storage_digest().to_string(),
            row().host_key_sha256
        );
        assert_eq!(binding.owner().kind(), kind);
        assert_eq!(binding.payload_digest().to_string(), digest);
        assert_eq!(binding.profile().map(|profile| profile.version()), version);
        assert_eq!(
            binding.profile().map(|p| p.memory_bytes().get() as i64),
            profile.map(|p| p.memory_max_bytes)
        );
        assert_eq!(
            (
                projected.created_at(),
                projected.expires_at(),
                projected.updated_at()
            ),
            (-1, 123_456, 1)
        );
    }
    for changed in [
        LegacyRequestRow {
            command: ORDINARY.trim(),
            ..row()
        },
        LegacyRequestRow {
            principal: "000000000000000000000002",
            ..row()
        },
        LegacyRequestRow {
            node: "gway-99998765322",
            ..row()
        },
        LegacyRequestRow {
            profile: Some(standard()),
            ..row()
        },
    ] {
        assert_eq!(
            project_legacy_request(changed),
            Err(LegacyProjectionError::DigestMismatch)
        );
    }
}

#[test]
fn deployment_digest_does_not_decide_the_request_kind() {
    assert_eq!(
        project_legacy_request(deployment(LegacyKindEvidence::InferExecution)),
        Err(LegacyProjectionError::AmbiguousKind)
    );
    let execution =
        project_legacy_request(deployment(LegacyKindEvidence::ConfirmedExecution)).unwrap();
    let deployed =
        project_legacy_request(deployment(LegacyKindEvidence::ConfirmedDeployment)).unwrap();
    assert_eq!(
        execution.binding().payload_digest(),
        deployed.binding().payload_digest()
    );
    assert_eq!(
        deployed.binding().payload_digest().to_string(),
        DEPLOYMENT_DIGEST
    );
    assert_eq!(
        execution.binding().owner().kind(),
        RequestKind::OrdinaryExecution
    );
    assert_eq!(deployed.binding().owner().kind(), RequestKind::Deployment);
    assert_ne!(execution.binding(), deployed.binding());

    assert_eq!(
        project_legacy_request(LegacyRequestRow {
            command: r#"deployment:[ "synthetic_app","0123456789abcdef0123456789abcdef01234567"]"#,
            ..deployment(LegacyKindEvidence::ConfirmedDeployment)
        }),
        Err(LegacyProjectionError::InvalidPayload)
    );
    assert_eq!(
        project_legacy_request(LegacyRequestRow {
            profile: Some(standard()),
            ..deployment(LegacyKindEvidence::ConfirmedDeployment)
        }),
        Err(LegacyProjectionError::InvalidProfile)
    );
}

#[test]
fn committed_profile_requires_consistent_values_and_zero_dispatch_flag() {
    for malformed in [
        LegacyProfileRow {
            dispatch_allowed: 1,
            ..standard()
        },
        LegacyProfileRow {
            dispatch_allowed: -1,
            ..standard()
        },
        LegacyProfileRow {
            name: "extended",
            ..standard()
        },
        LegacyProfileRow {
            seconds: 900,
            ..standard()
        },
        LegacyProfileRow {
            memory_max_bytes: 1_073_741_824,
            ..standard()
        },
    ] {
        assert_eq!(
            project_legacy_request(LegacyRequestRow {
                profile: Some(malformed),
                command_sha256: STANDARD_DIGEST,
                ..row()
            }),
            Err(LegacyProjectionError::InvalidProfile)
        );
    }
}

#[test]
fn historical_terminal_state_neither_creates_a_current_receipt_nor_cancellation() {
    for (raw, state) in [
        ("reserved", LedgerState::Reserved),
        ("dispatching", LedgerState::Dispatching),
        ("uncertain", LedgerState::Uncertain),
        ("dispatched", LedgerState::Dispatched),
        ("succeeded", LedgerState::Terminal(TerminalState::Succeeded)),
        ("failed", LedgerState::Terminal(TerminalState::Failed)),
        ("cancelled", LedgerState::Terminal(TerminalState::Cancelled)),
        ("timed_out", LedgerState::Terminal(TerminalState::TimedOut)),
        ("unknown", LedgerState::Terminal(TerminalState::Unknown)),
    ] {
        let snapshot = project_legacy_request(LegacyRequestRow {
            state: raw,
            ..row()
        })
        .unwrap();
        assert_eq!(snapshot.state(), state);
        assert_eq!(
            snapshot.worker_evidence(),
            if matches!(state, LedgerState::Terminal(_)) {
                WorkerEvidence::HistoricalTerminal
            } else {
                WorkerEvidence::None
            }
        );
        assert!(!snapshot.cancel_requested());
        assert_eq!(snapshot.legacy_exit_code(), None);
        assert_eq!(
            snapshot.binding(),
            project_legacy_request(row()).unwrap().binding()
        );
    }
    assert_eq!(
        project_legacy_request(LegacyRequestRow {
            state: "running",
            ..row()
        }),
        Err(LegacyProjectionError::InvalidState)
    );
}

#[test]
fn only_correlated_typed_rejections_or_profile_expiry_explain_legacy_failed() {
    let profiled = || LegacyRequestRow {
        profile: Some(standard()),
        command_sha256: STANDARD_DIGEST,
        ..row()
    };
    for (input, expected) in [
        (
            LegacyRequestRow {
                state: "failed",
                rejection: Some("capacity_or_admission"),
                ..row()
            },
            LedgerState::Rejected(StartRejection::CapacityExhausted),
        ),
        (
            LegacyRequestRow {
                state: "failed",
                rejection: Some("capacity_or_admission"),
                ..profiled()
            },
            LedgerState::Rejected(StartRejection::CapacityOrAdmission),
        ),
        // The stored pre-dispatch result can be due to the Python monotonic budget,
        // even though the wall-clock deadline has not yet passed.
        (
            LegacyRequestRow {
                state: "failed",
                expiry: Some("dispatch_deadline_exhausted"),
                ..profiled()
            },
            LedgerState::ExpiredBeforeDispatch,
        ),
    ] {
        let snapshot = project_legacy_request(input).unwrap();
        assert_eq!(snapshot.state(), expected);
        assert_eq!(snapshot.worker_evidence(), WorkerEvidence::None);
        assert!(!snapshot.cancel_requested());
        assert_eq!(snapshot.expires_at(), 123_456);
    }
    for input in [
        LegacyRequestRow {
            state: "reserved",
            rejection: Some("capacity_or_admission"),
            ..row()
        },
        LegacyRequestRow {
            state: "failed",
            rejection: Some("capacity_exhausted"),
            ..row()
        },
        LegacyRequestRow {
            state: "failed",
            expiry: Some("dispatch_deadline_exhausted"),
            ..row()
        },
        LegacyRequestRow {
            state: "failed",
            expiry: Some("dispatch_deadline_exhausted"),
            rejection: Some("capacity_or_admission"),
            ..profiled()
        },
        LegacyRequestRow {
            state: "failed",
            rejection: Some("capacity_or_admission"),
            ..deployment(LegacyKindEvidence::ConfirmedDeployment)
        },
    ] {
        assert_eq!(
            project_legacy_request(input),
            Err(LegacyProjectionError::ContradictoryEvidence)
        );
    }
}

#[test]
fn rejects_invalid_dates_and_keeps_plaintext_out_of_debug_and_errors() {
    for input in [
        LegacyRequestRow {
            expires_at: "1970-01-01T00:00:00.123456",
            ..row()
        },
        LegacyRequestRow {
            expires_at: "1970-01-01T00:00:00.123456001Z",
            ..row()
        },
        LegacyRequestRow {
            expires_at: row().created_at,
            ..row()
        },
        LegacyRequestRow {
            updated_at: "1969-12-31T23:59:59.999998Z",
            ..row()
        },
    ] {
        assert_eq!(
            project_legacy_request(input),
            Err(LegacyProjectionError::InvalidTimestamp)
        );
    }
    let snapshot = project_legacy_request(row()).unwrap();
    assert!(!format!("{snapshot:?}").contains("synthetic-legacy"));
    let error = project_legacy_request(LegacyRequestRow {
        command: "synthetic-secret-marker",
        ..row()
    })
    .unwrap_err();
    assert!(!format!("{error} {error:?}").contains("synthetic-secret-marker"));
}

#[test]
fn nonzero_fraction_beyond_nanoseconds_is_rejected_before_truncation() {
    for input in [
        LegacyRequestRow {
            expires_at: "1970-01-01T00:00:00.1234560001Z",
            ..row()
        },
        LegacyRequestRow {
            created_at: "1969-12-31T23:59:59.999999000001Z",
            ..row()
        },
        LegacyRequestRow {
            updated_at: "1969-12-31T20:00:00.00000100001-04:00",
            ..row()
        },
    ] {
        assert_eq!(
            project_legacy_request(input),
            Err(LegacyProjectionError::InvalidTimestamp)
        );
    }
}

#[test]
fn trailing_fractional_zeros_preserve_negative_utc_micros_and_adjacent_deadlines() {
    let original = project_legacy_request(LegacyRequestRow {
        created_at: "1969-12-31T23:59:59.999996Z",
        updated_at: "1969-12-31T23:59:59.999997Z",
        expires_at: "1969-12-31T23:59:59.999998Z",
        ..row()
    })
    .unwrap();
    let with_offsets = |expires_at| {
        project_legacy_request(LegacyRequestRow {
            created_at: "1970-01-01T05:29:59.999996000000+05:30",
            updated_at: "1969-12-31T19:59:59.999997000000-04:00",
            expires_at,
            ..row()
        })
        .unwrap()
    };
    let same = with_offsets("1970-01-01T05:29:59.999998000000+05:30");
    let later = with_offsets("1970-01-01T05:29:59.999999000000+05:30");

    assert_eq!(same, original);
    assert_eq!(
        (same.created_at(), same.updated_at(), same.expires_at()),
        (-4, -3, -2)
    );
    assert_eq!(later.binding(), same.binding());
    assert_eq!(later.expires_at(), -1);
    assert_eq!(later.expires_at() - same.expires_at(), 1);
}
