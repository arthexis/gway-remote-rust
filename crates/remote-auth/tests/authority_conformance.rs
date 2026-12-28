use remote_auth::{
    AuthError, CoreAccess, CredentialId, CredentialRecord, CredentialScope, CredentialSnapshot,
    PrincipalId, PrincipalOrigin, authorize_core,
};
use std::{any::TypeId, cell::RefCell, collections::BTreeMap};

const NOW: i64 = 1_799_999_999;
const PRESENTED: &str = "opaque synthetic input";
const ROOT: u16 = 1;
const LEAF: u16 = 3;

fn credential(n: u16) -> CredentialId {
    format!("{n:024x}").parse().unwrap()
}

fn principal(n: u16) -> PrincipalId {
    format!("{n:024x}").parse().unwrap()
}

fn record(n: u16, scope: CredentialScope, parent: Option<u16>) -> CredentialRecord {
    CredentialRecord {
        id: credential(n),
        scope,
        expires_at: NOW + 1,
        revoked: false,
        parent: parent.map(credential),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Authenticate,
    Record(CredentialId),
    OperatorBinding(CredentialId),
}

struct Snapshot {
    leaf: Result<CredentialId, AuthError>,
    records: BTreeMap<CredentialId, Result<CredentialRecord, AuthError>>,
    bindings: BTreeMap<CredentialId, Result<PrincipalId, AuthError>>,
    calls: RefCell<Vec<Call>>,
}

impl Snapshot {
    fn new(leaf: u16, rows: impl IntoIterator<Item = CredentialRecord>) -> Self {
        Self {
            leaf: Ok(credential(leaf)),
            records: rows.into_iter().map(|row| (row.id, Ok(row))).collect(),
            bindings: BTreeMap::new(),
            calls: RefCell::new(Vec::new()),
        }
    }

    fn assert_rejected_before_mapping(&self) {
        let calls = self.calls.borrow();
        assert_eq!(calls.first(), Some(&Call::Authenticate));
        assert!(
            !calls
                .iter()
                .skip(1)
                .any(|call| matches!(call, Call::Authenticate | Call::OperatorBinding(_)))
        );
    }
}

impl CredentialSnapshot for Snapshot {
    fn authenticate_leaf(&self, input: &str) -> Result<CredentialId, AuthError> {
        self.calls.borrow_mut().push(Call::Authenticate);
        if input != PRESENTED {
            return Err(AuthError::CredentialRejected);
        }
        self.leaf
    }

    fn record(&self, id: CredentialId) -> Result<Option<CredentialRecord>, AuthError> {
        self.calls.borrow_mut().push(Call::Record(id));
        self.records.get(&id).copied().transpose()
    }

    fn operator_binding(&self, root: CredentialId) -> Result<Option<PrincipalId>, AuthError> {
        self.calls.borrow_mut().push(Call::OperatorBinding(root));
        self.bindings.get(&root).copied().transpose()
    }
}

fn lineage() -> Snapshot {
    use CredentialScope::Execute;
    Snapshot::new(
        LEAF,
        [
            record(ROOT, Execute, None),
            record(2, Execute, Some(ROOT)),
            record(LEAF, Execute, Some(2)),
        ],
    )
}

#[test]
fn adapter_authenticates_once_before_reading_lineage_or_mapping_root() {
    let mut state = lineage();
    state.bindings.insert(credential(ROOT), Ok(principal(20)));
    state.bindings.insert(credential(LEAF), Ok(principal(99)));

    let allowed = authorize_core(&state, PRESENTED, CoreAccess::Execute, NOW).unwrap();
    assert_eq!(allowed.id(), principal(20));
    assert_eq!(allowed.origin(), PrincipalOrigin::EnrolledOperator);
    assert_eq!(allowed.access(), CoreAccess::Execute);
    assert_eq!(
        *state.calls.borrow(),
        [
            Call::Authenticate,
            Call::Record(credential(LEAF)),
            Call::Record(credential(2)),
            Call::Record(credential(ROOT)),
            Call::OperatorBinding(credential(ROOT)),
        ]
    );

    state.calls.borrow_mut().clear();
    let leaf_id = credential(LEAF).to_string();
    assert_eq!(
        authorize_core(&state, &leaf_id, CoreAccess::Read, NOW),
        Err(AuthError::CredentialRejected)
    );
    assert_eq!(*state.calls.borrow(), [Call::Authenticate]);
}

#[test]
fn scopes_grant_only_their_corresponding_core_access() {
    for (scope, can_read, can_execute) in [
        ("gway:read", true, false),
        ("gway:execute", true, true),
        ("gway:execute gway:read", true, true),
        ("gway:observer", true, false),
        ("gway:lcd-sound", false, false),
        ("gway:feed-publish", false, false),
        ("gway:request-publish", false, false),
        ("gway:feed-respond", false, false),
        ("gway:health-probe", false, false),
    ] {
        for (access, expected) in [
            (CoreAccess::Read, can_read),
            (CoreAccess::Execute, can_execute),
        ] {
            let state = Snapshot::new(ROOT, [record(ROOT, scope.parse().unwrap(), None)]);
            let decision = authorize_core(&state, PRESENTED, access, NOW);
            if expected {
                let decision = decision.unwrap();
                assert_eq!(decision.id(), principal(ROOT));
                assert_eq!(decision.origin(), PrincipalOrigin::HistoricalRoot);
                assert_eq!(decision.access(), access);
            } else {
                assert_eq!(decision, Err(AuthError::ScopeDenied), "{scope}");
                state.assert_rejected_before_mapping();
            }
        }
    }

    for invalid in [
        "gway:read gway:execute",
        "gway:READ",
        "gway:execute ",
        "gway:execute  gway:read",
        "gway:all",
    ] {
        assert_eq!(
            invalid.parse::<CredentialScope>(),
            Err(AuthError::InvalidScope)
        );
    }
}

#[test]
fn expiry_and_revocation_recheck_every_record_on_the_current_call() {
    use CredentialScope::Execute;
    for (position, expected) in [
        (LEAF, AuthError::CredentialRejected),
        (2, AuthError::LineageDenied),
        (ROOT, AuthError::LineageDenied),
    ] {
        for (expires_at, revoked) in [(NOW, false), (NOW - 1, false), (NOW + 1, true)] {
            let mut state = lineage();
            let key = credential(position);
            let current = state.records[&key].unwrap();
            state.records.insert(
                key,
                Ok(CredentialRecord {
                    expires_at,
                    revoked,
                    ..current
                }),
            );
            assert_eq!(
                authorize_core(&state, PRESENTED, CoreAccess::Execute, NOW),
                Err(expected)
            );
            state.assert_rejected_before_mapping();
        }

        let mut missing = lineage();
        missing.records.remove(&credential(position));
        assert_eq!(
            authorize_core(&missing, PRESENTED, CoreAccess::Execute, NOW),
            Err(expected)
        );
        missing.assert_rejected_before_mapping();

        let mut wrong_id = lineage();
        let key = credential(position);
        let parent = wrong_id.records[&key].unwrap().parent;
        wrong_id.records.insert(
            key,
            Ok(CredentialRecord {
                parent,
                ..record(25, Execute, None)
            }),
        );
        assert_eq!(
            authorize_core(&wrong_id, PRESENTED, CoreAccess::Execute, NOW),
            Err(expected)
        );
        wrong_id.assert_rejected_before_mapping();
    }
}

#[test]
fn leaf_scope_is_not_promoted_and_malformed_edges_fail_closed() {
    use CredentialScope::{Execute, FeedPublish, Observer, Read};

    let mut reduced = Snapshot::new(
        LEAF,
        [record(ROOT, Execute, None), record(LEAF, Read, Some(ROOT))],
    );
    reduced.bindings.insert(credential(ROOT), Ok(principal(20)));
    let read = authorize_core(&reduced, PRESENTED, CoreAccess::Read, NOW).unwrap();
    assert_eq!(
        (read.id(), read.access()),
        (principal(20), CoreAccess::Read)
    );
    reduced.calls.borrow_mut().clear();
    assert_eq!(
        authorize_core(&reduced, PRESENTED, CoreAccess::Execute, NOW),
        Err(AuthError::ScopeDenied)
    );
    reduced.assert_rejected_before_mapping();

    for (parent, child) in [
        (Read, Execute),
        (Observer, Read),
        (Read, Observer),
        (FeedPublish, Read),
    ] {
        let state = Snapshot::new(
            LEAF,
            [record(ROOT, parent, None), record(LEAF, child, Some(ROOT))],
        );
        assert_eq!(
            authorize_core(&state, PRESENTED, CoreAccess::Read, NOW),
            Err(AuthError::LineageDenied)
        );
        state.assert_rejected_before_mapping();
    }

    let malformed = Snapshot::new(
        LEAF,
        [
            record(ROOT, Read, None),
            record(2, Execute, Some(ROOT)),
            record(LEAF, Read, Some(2)),
        ],
    );
    assert_eq!(
        authorize_core(&malformed, PRESENTED, CoreAccess::Read, NOW),
        Err(AuthError::LineageDenied)
    );
    malformed.assert_rejected_before_mapping();
}

#[test]
fn rotated_leaves_preserve_historical_root_and_operator_roots_map_to_one_principal() {
    use CredentialScope::Execute;

    let first = Snapshot::new(3, [record(1, Execute, None), record(3, Execute, Some(1))]);
    let original = authorize_core(&first, PRESENTED, CoreAccess::Execute, NOW).unwrap();
    let rotated = Snapshot::new(
        4,
        [
            record(1, Execute, None),
            CredentialRecord {
                revoked: true,
                ..record(3, Execute, Some(1))
            },
            record(4, Execute, Some(1)),
        ],
    );
    let replacement = authorize_core(&rotated, PRESENTED, CoreAccess::Execute, NOW).unwrap();
    assert_eq!(replacement, original);
    assert_eq!(replacement.id(), principal(1));
    assert_eq!(replacement.origin(), PrincipalOrigin::HistoricalRoot);

    let other = Snapshot::new(6, [record(5, Execute, None), record(6, Execute, Some(5))]);
    assert_eq!(
        authorize_core(&other, PRESENTED, CoreAccess::Execute, NOW)
            .unwrap()
            .id(),
        principal(5)
    );

    for (root, leaf) in [(1, 3), (5, 6)] {
        let mut enrolled = Snapshot::new(
            leaf,
            [
                record(root, Execute, None),
                record(leaf, Execute, Some(root)),
            ],
        );
        enrolled
            .bindings
            .insert(credential(root), Ok(principal(20)));
        let decision = authorize_core(&enrolled, PRESENTED, CoreAccess::Execute, NOW).unwrap();
        assert_eq!(
            (decision.id(), decision.origin()),
            (principal(20), PrincipalOrigin::EnrolledOperator)
        );
    }
}

#[test]
fn non_execute_roots_cannot_claim_operator_mapping() {
    for scope in [CredentialScope::Read, CredentialScope::Observer] {
        let mut state = Snapshot::new(ROOT, [record(ROOT, scope, None)]);
        state.bindings.insert(credential(ROOT), Ok(principal(20)));
        assert_eq!(
            authorize_core(&state, PRESENTED, CoreAccess::Read, NOW),
            Err(AuthError::InvalidOperatorBinding)
        );
        assert_eq!(
            *state.calls.borrow(),
            [
                Call::Authenticate,
                Call::Record(credential(ROOT)),
                Call::OperatorBinding(credential(ROOT)),
            ]
        );
    }
}

#[test]
fn lineage_accepts_32_records_and_rejects_33_or_a_cycle() {
    use CredentialScope::Execute;
    for (length, accepted) in [(32, true), (33, false)] {
        let state = Snapshot::new(
            length,
            (1..=length).map(|n| record(n, Execute, (n > 1).then_some(n - 1))),
        );
        let decision = authorize_core(&state, PRESENTED, CoreAccess::Read, NOW);
        if accepted {
            assert_eq!(decision.unwrap().id(), principal(ROOT));
        } else {
            assert_eq!(decision, Err(AuthError::LineageDenied));
            state.assert_rejected_before_mapping();
        }
    }
    for rows in [
        vec![record(LEAF, Execute, Some(LEAF))],
        vec![
            record(LEAF, Execute, Some(2)),
            record(2, Execute, Some(ROOT)),
            record(ROOT, Execute, Some(2)),
        ],
    ] {
        let state = Snapshot::new(LEAF, rows);
        assert_eq!(
            authorize_core(&state, PRESENTED, CoreAccess::Read, NOW),
            Err(AuthError::LineageDenied)
        );
        state.assert_rejected_before_mapping();
    }
}

#[test]
fn adapter_errors_never_fall_back_to_public_id_or_historical_identity() {
    let failure = AuthError::RegistryUnavailable;
    let mut auth_error = lineage();
    auth_error.leaf = Err(failure);
    assert_eq!(
        authorize_core(&auth_error, PRESENTED, CoreAccess::Read, NOW),
        Err(failure)
    );
    assert_eq!(*auth_error.calls.borrow(), [Call::Authenticate]);

    for n in [LEAF, 2, ROOT] {
        let mut read_error = lineage();
        read_error.records.insert(credential(n), Err(failure));
        assert_eq!(
            authorize_core(&read_error, PRESENTED, CoreAccess::Read, NOW),
            Err(failure)
        );
        read_error.assert_rejected_before_mapping();
    }

    for error in [
        AuthError::RegistryUnavailable,
        AuthError::InvalidOperatorBinding,
    ] {
        let mut broken_binding = lineage();
        broken_binding.bindings.insert(credential(ROOT), Err(error));
        assert_eq!(
            authorize_core(&broken_binding, PRESENTED, CoreAccess::Read, NOW),
            Err(error)
        );
        assert_eq!(
            broken_binding.calls.borrow().last(),
            Some(&Call::OperatorBinding(credential(ROOT)))
        );
    }
}

#[test]
fn identity_types_are_distinct_canonical_and_redacted_in_debug() {
    let hex = "0123456789abcdef01234567";
    let key = hex.parse::<CredentialId>().unwrap();
    let owner = hex.parse::<PrincipalId>().unwrap();
    assert_ne!(TypeId::of::<CredentialId>(), TypeId::of::<PrincipalId>());
    assert_eq!(key.to_string(), hex);
    assert_eq!(owner.to_string(), hex);
    assert!(!format!("{key:?} {owner:?}").contains(hex));

    for invalid in [
        "",
        &hex[..23],
        &format!("{hex}0"),
        &hex.to_uppercase(),
        &format!("z{}", &hex[1..]),
    ] {
        assert_eq!(
            invalid.parse::<CredentialId>(),
            Err(AuthError::InvalidCredentialId)
        );
        assert_eq!(
            invalid.parse::<PrincipalId>(),
            Err(AuthError::InvalidPrincipalId)
        );
    }
}
