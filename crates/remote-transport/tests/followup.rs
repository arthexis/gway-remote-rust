use remote_auth::*;
use remote_ledger::*;
use remote_protocol::{
    ExecutionProfile, LegacyCursor, LegacyOperation, LegacyRequest, NodeId, ProfileBinding,
    ProfileWireVersion, RequestId, ShellCommand, StartRejection, TerminalState,
};
use remote_transport::*;
use std::{
    fs,
    io::{self, Read, Write},
    net::Ipv4Addr,
    num::NonZeroU32,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

const RID: &str = "00000000000000000000000000000001";
const NODE: &str = "test-node-a";
const KEY: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NOW: i64 = 100;
const LIMIT: NonZeroU32 = NonZeroU32::new(10).unwrap();

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "remote-transport-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let builder = fs::DirBuilder::new();
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = builder;
                builder.mode(0o700);
                builder
            };
            match builder.create(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create temporary fixture: {error}"),
            }
        }
    }

    fn ledger(&self) -> PathBuf {
        self.0.join("ledger.sqlite")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Credentials(CredentialId);

impl CredentialSnapshot for Credentials {
    fn authenticate_leaf(&self, presented: &str) -> Result<CredentialId, AuthError> {
        assert_eq!(presented, "synthetic-authority");
        Ok(self.0)
    }

    fn record(&self, id: CredentialId) -> Result<Option<CredentialRecord>, AuthError> {
        assert_eq!(id, self.0);
        Ok(Some(CredentialRecord {
            id,
            scope: CredentialScope::Execute,
            expires_at: NOW + 500,
            revoked: false,
            parent: None,
        }))
    }

    fn operator_binding(&self, root: CredentialId) -> Result<Option<PrincipalId>, AuthError> {
        assert_eq!(root, self.0);
        Ok(None)
    }
}

fn rid() -> RequestId {
    RID.parse().unwrap()
}
fn result() -> Followup {
    Followup::Result(LegacyCursor::new(7).unwrap())
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(60)
}
fn setup(profile: Option<ProfileBinding>) -> (Scratch, WriterSession, RequestBinding) {
    let dir = Scratch::new();
    let mut writer = WriterSession::create_new(&dir.ledger(), LIMIT).unwrap();
    let kind = if profile.is_some() {
        RequestKind::ProfiledExecution
    } else {
        RequestKind::OrdinaryExecution
    };
    let owner = RequestOwner::from_trusted_ledger(
        rid(),
        format!("{:024x}", 1).parse().unwrap(),
        NODE.parse().unwrap(),
        KEY.parse().unwrap(),
        kind,
    );
    let binding = RequestBinding::execution(
        owner,
        &ShellCommand::new("synthetic-private".into()).unwrap(),
        profile,
    )
    .unwrap();
    writer.reserve(&binding, 100, 200).unwrap();
    (dir, writer, binding)
}
fn claim(w: &mut WriterSession, b: &RequestBinding) -> DispatchClaim {
    let ClaimOutcome::Claimed(c) = w.claim(b, 101).unwrap() else {
        panic!("missing claim")
    };
    c
}

struct Enrollment(PinnedEndpoint, bool);
impl EnrollmentSnapshot for Enrollment {
    fn resolve(&self, _: &NodeId) -> Result<Option<NodeEnrollment>, AuthError> {
        Ok(Some(if self.1 {
            NodeEnrollment::Revoked
        } else {
            NodeEnrollment::Attested {
                endpoint: self.0.clone(),
                class: NodeClass::Managed,
                identity_valid_until: 600,
            }
        }))
    }
}

#[derive(Default)]
struct Channel {
    user: u8,
    node: Option<&'static str>,
    key: Option<&'static str>,
    profiled: bool,
    revoked: bool,
    fail: &'static str,
    sent: Vec<u8>,
    input_closed: bool,
    bytes: Vec<u8>,
    read: usize,
    finished: bool,
    until: Option<Instant>,
}
impl Channel {
    fn reply(fields: &str) -> Self {
        let raw = format!(r#"{{"node":"{NODE}","request_id":"{RID}",{fields}}}"#);
        Self {
            bytes: raw.into_bytes(),
            ..Self::default()
        }
    }
    fn success() -> Self {
        Self::reply(
            r#""schema":1,"status":"succeeded","stdout":"","stderr":"","truncated":false,"cursor":null,"exit_code":0,"started_at":null,"finished_at":null"#,
        )
    }
    fn check(&self, step: &str) -> io::Result<()> {
        if self.fail == step {
            Err(io::Error::other("synthetic-private"))
        } else {
            Ok(())
        }
    }
}
impl Write for Channel {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        assert!(self.until.is_some() && !self.input_closed);
        if !self.sent.is_empty() {
            self.check("write")?;
        }
        let n = b.len().min(3);
        self.sent.extend_from_slice(&b[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.check("flush")
    }
}
impl Read for Channel {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        assert!(self.input_closed);
        self.check("read")?;
        let n = b.len().min(509).min(self.bytes.len() - self.read);
        b[..n].copy_from_slice(&self.bytes[self.read..self.read + n]);
        self.read += n;
        Ok(n)
    }
}
impl LegacyChannel for &mut Channel {
    fn authenticate(&mut self, until: Instant) -> io::Result<AuthenticatedNodeCall> {
        assert!(self.until.replace(until).is_none());
        let store = Credentials(format!("{:024x}", self.user.max(1)).parse().unwrap());
        let intent = if self.profiled {
            NodeIntent::ProfiledExecution
        } else {
            NodeIntent::OrdinaryExecution
        };
        let principal =
            authorize_core(&store, "synthetic-authority", intent.required_access(), NOW).unwrap();
        let ep = PinnedEndpoint::new(
            self.node.unwrap_or(NODE).parse().unwrap(),
            Ipv4Addr::new(10, 254, 240, 11),
            self.key.unwrap_or(KEY).parse().unwrap(),
        )
        .unwrap();
        let route = resolve_node_route(
            &Enrollment(ep.clone(), false),
            principal,
            ep.node(),
            intent,
            NOW,
        )
        .unwrap();
        route
            .authenticate_peer(
                &Enrollment(ep.clone(), self.revoked),
                principal,
                &ObservedPeer::from_verified_transport(ep),
                NOW,
            )
            .map_err(|_| io::Error::other("revoked"))
    }
    fn close_input(&mut self) -> io::Result<()> {
        self.check("close")?;
        self.input_closed = true;
        Ok(())
    }
    fn finish(self) -> io::Result<()> {
        assert_eq!(self.read, self.bytes.len());
        self.finished = true;
        self.check("finish")
    }
}
fn send(
    w: &WriterSession,
    op: Followup,
    c: &mut Channel,
) -> Result<ReceivedFollowup, ExchangeError> {
    PendingFollowup::load(w, rid(), op)?.exchange(c, deadline())
}

#[test]
fn refusal_before_io_and_no_followup_on_proven_rejection() {
    let (_dir, mut w, b) = setup(None);
    assert!(matches!(
        PendingFollowup::load(&w, rid(), result()),
        Err(ExchangeError::Unsupported)
    ));
    let ticket = claim(&mut w, &b);
    let mut expired = Channel::default();
    assert!(matches!(
        PendingFollowup::load(&w, rid(), result())
            .unwrap()
            .exchange(&mut expired, Instant::now()),
        Err(ExchangeError::DeadlineBeforeSend)
    ));
    assert!(expired.until.is_none());
    for mut c in [
        Channel {
            user: 2,
            ..Default::default()
        },
        Channel {
            revoked: true,
            ..Default::default()
        },
        Channel {
            node: Some("test-node-b"),
            ..Default::default()
        },
        Channel {
            key: Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            ..Default::default()
        },
        Channel {
            profiled: true,
            ..Default::default()
        },
    ] {
        assert!(matches!(
            send(&w, Followup::Cancel, &mut c),
            Err(ExchangeError::Peer)
        ));
        assert!(c.sent.is_empty());
    }
    w.record_dispatch(
        ticket,
        DispatchEvidence::Rejected(StartRejection::CapacityExhausted),
        102,
    )
    .unwrap();
    assert!(matches!(
        PendingFollowup::load(&w, rid(), result()),
        Err(ExchangeError::Unsupported)
    ));
}

#[test]
fn ambiguous_io_never_releases_a_new_claim_after_restart() {
    let (dir, mut w, b) = setup(None);
    let _ticket = claim(&mut w, &b);
    let prior = w.get(rid()).unwrap().unwrap();
    for fail in ["write", "flush", "close", "read", "finish"] {
        let mut c = Channel::reply(r#""status":"cancel_requested""#);
        c.fail = fail;
        assert!(matches!(
            send(&w, Followup::Cancel, &mut c),
            Err(ExchangeError::Uncertain)
        ));
        assert!(!c.sent.is_empty());
    }
    drop(w);
    let mut w = WriterSession::open_existing(&dir.ledger(), LIMIT).unwrap();
    assert_eq!(w.get(rid()).unwrap(), Some(prior));
    assert!(matches!(w.claim(&b, 110).unwrap(), ClaimOutcome::Prior(_)));
    let mut c = Channel::success();
    let (row, _) = send(&w, result(), &mut c)
        .unwrap()
        .reconcile(&mut w, 111)
        .unwrap();
    assert_eq!(row.legacy_exit_code(), Some(0));
}

#[test]
fn strict_correlation_and_one_byte_overflow_probe() {
    let (_dir, mut w, b) = setup(None);
    let _ticket = claim(&mut w, &b);
    let valid = String::from_utf8(Channel::success().bytes).unwrap();
    for bytes in [
        vec![],
        vec![255],
        valid
            .replace(RID, "00000000000000000000000000000002")
            .into_bytes(),
        valid.replace(NODE, "test-node-b").into_bytes(),
        valid
            .replace("null,\"exit_code\"", "6,\"exit_code\"")
            .into_bytes(),
        valid
            .replacen('{', r#"{"status":"failed","#, 1)
            .into_bytes(),
        format!("{valid}{}", "{}").into_bytes(),
    ] {
        let mut c = Channel {
            bytes,
            ..Default::default()
        };
        assert!(matches!(
            send(&w, result(), &mut c),
            Err(ExchangeError::Uncertain)
        ));
    }
    let mut c = Channel::success();
    c.bytes.resize(140000, b' ');
    assert!(matches!(
        send(&w, result(), &mut c),
        Err(ExchangeError::Uncertain)
    ));
    assert_eq!(c.read, 131073);
    assert!(!c.finished);
    let mut c = Channel::success();
    c.bytes.resize(131072, b' ');
    let until = Instant::now() + Duration::from_secs(10);
    PendingFollowup::load(&w, rid(), result())
        .unwrap()
        .exchange(&mut c, until)
        .unwrap();
    assert_eq!(c.until, Some(until));
    assert!(c.finished);
    assert!(c.sent.len() <= 8192 && !c.sent.contains(&b'\n'));
    assert_eq!(
        LegacyRequest::decode(&c.sent).unwrap().operation(),
        &LegacyOperation::Result {
            cursor: LegacyCursor::new(7).unwrap()
        }
    );
}

#[test]
fn racing_cancel_ack_cannot_reopen_a_terminal_result_or_cross_stores() {
    let (dir, mut w, b) = setup(None);
    let ticket = claim(&mut w, &b);
    w.record_dispatch(ticket, DispatchEvidence::Uncertain, 102)
        .unwrap();
    let (_other, mut foreign, second) = setup(None);
    let _other_ticket = claim(&mut foreign, &second);
    let ack = || Channel::reply(r#""status":"cancel_requested""#);
    let late = send(&w, Followup::Cancel, &mut ack()).unwrap();
    let received = send(&w, result(), &mut Channel::success()).unwrap();
    assert!(matches!(
        send(&w, result(), &mut Channel::success())
            .unwrap()
            .reconcile(&mut foreign, 103),
        Err(LedgerError::WrongLedger)
    ));
    assert_eq!(
        foreign.get(rid()).unwrap().unwrap().state(),
        LedgerState::Dispatching
    );
    let (pending, _) = send(&w, Followup::Cancel, &mut ack())
        .unwrap()
        .reconcile(&mut w, 104)
        .unwrap();
    assert!(pending.cancel_requested());
    assert_eq!(pending.state(), LedgerState::Dispatched);
    drop(w);
    let mut w = WriterSession::open_existing(&dir.ledger(), LIMIT).unwrap();
    let (done, _) = received.reconcile(&mut w, 105).unwrap();
    assert_eq!(
        done.state(),
        LedgerState::Terminal(TerminalState::Succeeded)
    );
    assert_eq!(late.reconcile(&mut w, 106).unwrap().0, done);
    assert!(matches!(
        PendingFollowup::load(&w, rid(), Followup::Cancel),
        Err(ExchangeError::Unsupported)
    ));
    assert!(matches!(w.claim(&b, 107).unwrap(), ClaimOutcome::Prior(_)));
}

#[test]
fn profile_v2_and_v3_followups_preserve_exact_wire_budget() {
    for (version, fields) in [
        (
            ProfileWireVersion::RuntimeOnly,
            r#""runtime_seconds":300,"profile_version":2"#,
        ),
        (
            ProfileWireVersion::RuntimeAndMemory,
            r#""runtime_seconds":300,"profile_version":3,"memory_max_bytes":536870912"#,
        ),
    ] {
        let binding = ProfileBinding::new(ExecutionProfile::Standard, version);
        let (_dir, mut w, b) = setup(Some(binding));
        let _ticket = claim(&mut w, &b);
        let mut wrong = Channel::reply(
            r#""status":"cancel_requested","runtime_seconds":900,"profile_version":2"#,
        );
        wrong.profiled = true;
        assert!(matches!(
            send(&w, Followup::Cancel, &mut wrong),
            Err(ExchangeError::Uncertain)
        ));
        let mut c = Channel::reply(&format!(r#""status":"cancel_requested",{fields}"#));
        c.profiled = true;
        let observation = send(&w, Followup::Cancel, &mut c).unwrap();
        assert!(c.until.unwrap() <= Instant::now() + Duration::from_secs(15));
        assert_eq!(
            LegacyRequest::decode(&c.sent).unwrap().operation(),
            &LegacyOperation::CancelProfile { binding }
        );
        observation.reconcile(&mut w, 103).unwrap();
        let mut c = Channel::success();
        c.profiled = true;
        c.bytes.pop();
        c.bytes.extend_from_slice(format!(",{fields}}}").as_bytes());
        let received = send(&w, result(), &mut c).unwrap();
        assert_eq!(
            LegacyRequest::decode(&c.sent).unwrap().operation(),
            &LegacyOperation::ResultProfile {
                cursor: LegacyCursor::new(7).unwrap(),
                binding
            }
        );
        assert_eq!(
            received
                .reconcile(&mut w, 104)
                .unwrap()
                .0
                .legacy_exit_code(),
            Some(0)
        );
    }
}

#[test]
fn a_racing_typed_rejection_prevents_release_of_a_contradictory_reply() {
    let (_dir, mut w, b) = setup(None);
    let ticket = claim(&mut w, &b);
    let observed = send(&w, result(), &mut Channel::success()).unwrap();
    let rejected = w
        .record_dispatch(
            ticket,
            DispatchEvidence::Rejected(StartRejection::CapacityExhausted),
            102,
        )
        .unwrap();
    assert!(matches!(
        observed.reconcile(&mut w, 103),
        Err(LedgerError::InvalidTransition)
    ));
    assert_eq!(w.get(rid()).unwrap(), Some(rejected));
    assert!(matches!(w.claim(&b, 104).unwrap(), ClaimOutcome::Prior(_)));
}

#[cfg(unix)]
#[path = "support/openssh.rs"]
mod openssh;

#[test]
fn submit_requires_a_durable_claim_and_lost_send_never_replays_after_reopen() {
    let (dir, mut writer, binding) = setup(None);
    let mut first = Channel {
        fail: "write",
        ..Channel::reply(r#""status":"accepted""#)
    };
    let mut retry = Channel::reply(r#""status":"accepted""#);
    let ready = PendingSubmit::new(binding.clone())
        .unwrap()
        .authenticate(&mut first, deadline())
        .unwrap();
    let concurrent = PendingSubmit::new(binding)
        .unwrap()
        .authenticate(&mut retry, deadline())
        .unwrap();
    let StartOutcome::Claimed(dispatch) = ready.claim(&mut writer, 101).unwrap() else {
        panic!("first submission must win");
    };
    assert_eq!(
        writer.get(rid()).unwrap().unwrap().state(),
        LedgerState::Dispatching
    );
    drop(writer);
    let completion = dispatch.send();
    let mut writer = WriterSession::open_existing(&dir.ledger(), LIMIT).unwrap();
    let StartOutcome::Prior(prior) = concurrent.claim(&mut writer, 102).unwrap() else {
        panic!("a consumed claim must survive reopen");
    };
    assert_eq!(prior.state(), LedgerState::Dispatching);
    assert_eq!(
        completion.persist(&mut writer, 103).unwrap().state(),
        LedgerState::Uncertain
    );
    assert!(!first.sent.is_empty());
    assert!(retry.sent.is_empty());
}

#[test]
fn accepted_start_uses_exact_stored_profile_and_command() {
    let profile = ProfileBinding::new(
        ExecutionProfile::Extended,
        ProfileWireVersion::RuntimeAndMemory,
    );
    let (_dir, mut writer, binding) = setup(Some(profile));
    let mut channel = Channel {
        profiled: true,
        ..Channel::reply(
            r#""status":"accepted","profile_version":3,"runtime_seconds":900,"memory_max_bytes":1073741824"#,
        )
    };
    let ready = PendingSubmit::new(binding)
        .unwrap()
        .authenticate(&mut channel, deadline())
        .unwrap();
    let StartOutcome::Claimed(dispatch) = ready.claim(&mut writer, 101).unwrap() else {
        panic!("missing claim");
    };
    let stored = dispatch.send().persist(&mut writer, 102).unwrap();
    assert_eq!(stored.state(), LedgerState::Dispatched);
    let request = LegacyRequest::decode(&channel.sent).unwrap();
    let LegacyOperation::SubmitProfile { command, binding } = request.operation() else {
        panic!("missing profile");
    };
    assert_eq!(*binding, profile);
    assert_eq!(command.as_str(), "synthetic-private");
}

#[test]
fn submit_rejects_wrong_peer_and_same_id_with_changed_payload_before_claim() {
    let (_dir, mut writer, binding) = setup(None);
    let changed = RequestBinding::execution(
        binding.owner().clone(),
        &ShellCommand::new("another synthetic command".into()).unwrap(),
        None,
    )
    .unwrap();
    let mut wrong_peer = Channel {
        user: 2,
        ..Channel::default()
    };
    assert!(matches!(
        PendingSubmit::new(binding.clone())
            .unwrap()
            .authenticate(&mut wrong_peer, deadline()),
        Err(ExchangeError::Peer)
    ));
    assert!(wrong_peer.sent.is_empty());

    for already_claimed in [false, true] {
        if already_claimed {
            let _claim = claim(&mut writer, &binding);
        }
        let before = writer.get(rid()).unwrap();
        let mut channel = Channel::default();
        let ready = PendingSubmit::new(changed.clone())
            .unwrap()
            .authenticate(&mut channel, deadline())
            .unwrap();
        assert!(matches!(
            ready.claim(&mut writer, 102),
            Err(ExchangeError::Ledger(LedgerError::BindingMismatch))
        ));
        assert_eq!(writer.get(rid()).unwrap(), before);
        assert!(channel.sent.is_empty());
    }
}

#[test]
fn legacy_submit_distinguishes_proven_rejection_from_uncertain_acknowledgements() {
    for (mut channel, rejection) in [
        (
            Channel::reply(r#""status":"rejected","reason":"capacity_exhausted""#),
            true,
        ),
        (
            Channel::reply(r#""status":"rejected","failure_stage":"worker_readiness""#),
            false,
        ),
        (
            Channel::reply(r#""status":"accepted","status":"accepted""#),
            false,
        ),
        (
            Channel::reply(
                r#""status":"accepted","profile_version":3,"runtime_seconds":900,"memory_max_bytes":1073741824"#,
            ),
            false,
        ),
        (
            Channel {
                bytes: vec![b'{'],
                ..Channel::default()
            },
            false,
        ),
        (
            Channel {
                fail: "finish",
                ..Channel::reply(r#""status":"accepted""#)
            },
            false,
        ),
    ] {
        let (_dir, mut writer, binding) = setup(None);
        let ready = PendingSubmit::new(binding.clone())
            .unwrap()
            .authenticate(&mut channel, deadline())
            .unwrap();
        let StartOutcome::Claimed(dispatch) = ready.claim(&mut writer, 101).unwrap() else {
            panic!("missing claim")
        };
        let observed = dispatch.send().persist(&mut writer, 102).unwrap();
        if rejection {
            assert_eq!(
                observed.state(),
                LedgerState::Rejected(StartRejection::CapacityExhausted)
            );
        } else {
            assert_eq!(observed.state(), LedgerState::Uncertain);
        }
        assert!(matches!(
            writer.claim(&binding, 103).unwrap(),
            ClaimOutcome::Prior(_)
        ));
    }
}

#[test]
fn legacy_submit_at_reservation_expiry_sends_no_bytes() {
    let (_dir, mut writer, binding) = setup(None);
    let mut channel = Channel::default();
    let ready = PendingSubmit::new(binding)
        .unwrap()
        .authenticate(&mut channel, deadline())
        .unwrap();
    let StartOutcome::Prior(prior) = ready.claim(&mut writer, 200).unwrap() else {
        panic!("expired request was claimed")
    };
    assert_eq!(prior.state(), LedgerState::ExpiredBeforeDispatch);
    assert!(channel.sent.is_empty());
}

#[path = "support/watchtower_cutover.rs"]
mod watchtower_cutover;
