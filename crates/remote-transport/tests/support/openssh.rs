use super::{Credentials, NOW, Scratch};
use remote_auth::{
    AuthError, AuthorizedPrincipal, CoreAccess, LegacyEnrollmentSource, NodeIntent, NodeRoute,
    authorize_core, resolve_node_route,
};
use remote_transport::OpenSshPlan;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
};

// Synthetic SSH string("ssh-ed25519") + string(bytes 0..31).
// SHA-256 computed independently on the wire blob, not the Base64 text.
const BLOB: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f";
const DIGEST: &str = "66402c9468c58941dd19ffd650bf2b42f9226f83d3bd06ad515d0e5104a77020";
const NAME: &str = "gway-987654321";
const PRIVATE: &str = "synthetic-not-a-real-private-key";
const MAX: usize = 131072;
fn user(n: u8) -> AuthorizedPrincipal {
    authorize_core(
        &Credentials(format!("{n:024x}").parse().unwrap()),
        "synthetic-authority",
        CoreAccess::Execute,
        NOW,
    )
    .unwrap()
}
fn write(path: &Path, data: impl AsRef<[u8]>) {
    fs::write(path, data).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}
fn line() -> String {
    format!("{NAME} ssh-ed25519 {BLOB} fixture\n")
}
struct Fixture {
    _scratch: Scratch,
    source: LegacyEnrollmentSource,
    route: NodeRoute,
    key: PathBuf,
    hosts: PathBuf,
    pins: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let scratch = Scratch::new();
        let base = scratch.0.canonicalize().unwrap();
        let inventory = base.join("inventory");
        let pins = base.join("pins");
        let key = base.join("identity");
        let hosts = base.join("hosts");
        write(
            &inventory,
            r#"{"schema":1,"source":"watchtower-enrollment-ledger","generated_at":"1970-01-01T00:01:40Z","nodes":[{"node":"gway-987654321","registered":true,"registration_state":"active","identity_verified":true,"address":"10.254.99.7","reachable":"unknown","execute_eligible":true,"execute_available":false}]}"#,
        );
        write(
            &pins,
            format!(
                r#"{{"enabled":true,"node":"{NAME}","ssh_host_alias":"{NAME}","address":"10.254.99.7","remote_user":"fixture_user","identity_file":"{}","known_hosts":"{}","host_key_sha256":"{DIGEST}"}}"#,
                key.display(),
                hosts.display()
            ),
        );
        write(&key, PRIVATE);
        write(&hosts, line());
        let source = LegacyEnrollmentSource::new(
            inventory,
            pins.clone(),
            base.metadata().unwrap().uid(),
            NOW,
        );
        let route = resolve_node_route(
            &source,
            user(1),
            &NAME.parse().unwrap(),
            NodeIntent::OrdinaryExecution,
            NOW,
        )
        .unwrap();
        Self {
            _scratch: scratch,
            source,
            route,
            key,
            hosts,
            pins,
        }
    }
    fn plan(&self) -> Result<OpenSshPlan, AuthError> {
        OpenSshPlan::prepare(&self.source, &self.route, user(1))
    }
    fn reject(&self) {
        let err = self.plan().err().expect("unexpected SSH plan");
        let msg = format!("{err:?}");
        for sensitive in [
            PRIVATE,
            "fixture_user",
            BLOB,
            DIGEST,
            self.key.to_str().unwrap(),
            self.hosts.to_str().unwrap(),
        ] {
            assert!(!msg.contains(sensitive));
        }
    }
}

#[test]
fn fixed_argv_uses_only_selected_material_and_one_forced_command() {
    let f = Fixture::new();
    write(
        &f.hosts,
        format!(
            "# comment\r\nother ssh-ed25519 {BLOB}\r\n{}",
            line().replace('\n', "\r\n")
        ),
    );
    let plan = f.plan().unwrap();
    let args = plan.arguments();
    assert_eq!(&args[..3], ["-F", "/dev/null", "-T"]);
    assert_eq!(
        &args[args.len() - 4..],
        ["-l", "fixture_user", "10.254.99.7", "gway-exec-protocol-v1"]
    );
    let options = &args[3..args.len() - 4];
    assert!(
        options
            .iter()
            .all(|a| a.starts_with("-o") && !a.contains(char::is_whitespace))
    );
    for option in [
        "StrictHostKeyChecking=yes",
        "GlobalKnownHostsFile=none",
        "IdentityAgent=none",
        "IdentitiesOnly=yes",
        "BatchMode=yes",
        "ProxyCommand=none",
        "ControlPath=none",
        "ClearAllForwardings=yes",
        "PermitLocalCommand=no",
        "HostKeyAlgorithms=ssh-ed25519",
        &format!("HostKeyAlias={NAME}"),
        &format!("UserKnownHostsFile={}", f.hosts.display()),
        &format!("IdentityFile={}", f.key.display()),
    ] {
        assert!(options.contains(&format!("-o{option}")));
    }
    assert!(
        !args
            .iter()
            .any(|arg| arg.contains(PRIVATE) || arg.contains(BLOB))
    );
}

#[test]
fn host_selection_requires_one_exact_alias_and_matching_wire_blob() {
    let f = Fixture::new();
    let valid = line();
    for text in [
        valid.replace(NAME, "other"),
        valid.repeat(2),
        valid.replace(BLOB, "%%%"),
        valid.replace("ssh-ed25519", "ssh-rsa"),
        valid.replace("GhscHR4f", "GhscHR4e"),
        valid.replace("fixture", "\0"),
        valid.replace("fixture", "\rhidden"),
    ] {
        write(&f.hosts, text);
        f.reject();
    }
    for alias in [
        "*",
        "gway-*",
        "other,gway-987654321",
        "@revoked",
        "|1|opaque|hash",
        "GWAY-987654321",
        "!other",
    ] {
        write(&f.hosts, format!("{valid}{alias} ssh-ed25519 {BLOB}\n"));
        f.reject();
    }
}

#[test]
fn exact_file_bounds_and_private_modes_apply_to_both_files() {
    let f = Fixture::new();
    for path in [&f.hosts, &f.key] {
        let original = fs::read(path).unwrap();
        let mut bytes = original.clone();
        bytes.resize(MAX, b' ');
        write(path, &bytes);
        assert!(f.plan().is_ok());
        bytes.push(b' ');
        write(path, bytes);
        f.reject();
        write(path, &original);
        fs::set_permissions(path, fs::Permissions::from_mode(0o640)).unwrap();
        f.reject();
        write(path, &original);
    }
}

#[test]
fn replacement_after_route_selection_is_checked_again() {
    for host in [false, true] {
        let f = Fixture::new();
        let selected = if host { &f.hosts } else { &f.key };
        let other = selected.with_extension("other");
        fs::rename(selected, &other).unwrap();
        symlink(&other, selected).unwrap();
        f.reject();
        fs::remove_file(selected).unwrap();
        fs::hard_link(&other, selected).unwrap();
        f.reject();
        fs::remove_file(&other).unwrap();
        assert!(f.plan().is_ok());
        fs::remove_file(selected).unwrap();
        fs::create_dir(selected).unwrap();
        f.reject();
    }
}

#[test]
fn pin_changes_cannot_substitute_principal_or_expand_arguments() {
    let f = Fixture::new();
    assert!(OpenSshPlan::prepare(&f.source, &f.route, user(2)).is_err());
    let pins = fs::read_to_string(&f.pins).unwrap();
    for changed in [
        pins.replace(DIGEST, &"b".repeat(64)),
        pins.replace("fixture_user", "-oProxyCommand=other"),
        pins.replace("fixture_user", "user;other"),
        pins.replace("10.254.99.7", "10.254.99.8"),
        pins.replace("true", "false"),
        pins.replace(f.key.to_str().unwrap(), f.hosts.to_str().unwrap()),
    ] {
        write(&f.pins, changed);
        f.reject();
    }
    for name in [
        "%h",
        "$HOME",
        "key other",
        "key;other",
        "key=arg",
        "key#other",
        "./identity",
    ] {
        let path = f.key.with_file_name(name);
        write(&path, PRIVATE);
        write(
            &f.pins,
            pins.replace(f.key.to_str().unwrap(), path.to_str().unwrap()),
        );
        f.reject();
    }
}

#[test]
fn matching_digest_alone_cannot_change_the_embedded_algorithm() {
    let f = Fixture::new();
    // Keep both the enrolled digest and the complete wire blob unchanged.
    for declared in ["ecdsa-sha2-nistp256", "ssh-rsa"] {
        write(&f.hosts, line().replace("ssh-ed25519", declared));
        assert!(matches!(f.plan(), Err(AuthError::PeerMismatch)));
    }
    write(&f.hosts, line());
    assert!(f.plan().is_ok());
}

#[test]
fn writable_parent_or_directory_alias_invalidates_material() {
    let f = Fixture::new();
    let folder = f.key.with_file_name("materials");
    fs::create_dir(&folder).unwrap();
    let nested = folder.join("key");
    write(&nested, PRIVATE);
    let pins = fs::read_to_string(&f.pins).unwrap();
    let select = |path: &Path| {
        write(
            &f.pins,
            pins.replace(f.key.to_str().unwrap(), path.to_str().unwrap()),
        )
    };
    select(&nested);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o770)).unwrap();
    f.reject();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(f.plan().is_ok());
    let alias = f.key.with_file_name("alias");
    symlink(&folder, &alias).unwrap();
    select(&alias.join("key"));
    f.reject();
}

#[cfg(target_os = "linux")]
#[test]
fn cancelled_channel_never_reads_authority_or_consumes_another_claim() {
    use remote_ledger::{ClaimOutcome, RequestBinding, WriterSession};
    use remote_protocol::{RequestId, ShellCommand};
    use remote_transport::{ExchangeError, Followup, PendingFollowup, SshCancel};
    use std::time::{Duration, Instant};

    let fixture = Fixture::new();
    let mut writer = WriterSession::create_new(
        &fixture._scratch.0.join("ledger.sqlite"),
        8.try_into().unwrap(),
    )
    .unwrap();
    let id = RequestId::generate().unwrap();
    let owner = remote_auth::RequestOwner::from_trusted_ledger(
        id,
        fixture.route.principal(),
        fixture.route.endpoint().node().clone(),
        fixture.route.endpoint().host_key(),
        remote_auth::RequestKind::OrdinaryExecution,
    );
    let binding =
        RequestBinding::execution(owner, &ShellCommand::new(PRIVATE.into()).unwrap(), None)
            .unwrap();
    writer.reserve(&binding, NOW, NOW + 200).unwrap();
    assert!(matches!(
        writer.claim(&binding, NOW + 1).unwrap(),
        ClaimOutcome::Claimed(_)
    ));
    let prior = writer.get(id).unwrap();
    let cancel = SshCancel::new().unwrap();
    cancel.clone().cancel().unwrap();
    let reply = PendingFollowup::load(&writer, id, Followup::Cancel)
        .unwrap()
        .exchange_openssh(
            fixture.route,
            |_| panic!("authority must not be read"),
            cancel,
            Instant::now() + Duration::from_secs(10),
        );
    assert!(matches!(reply, Err(ExchangeError::Peer)));
    assert_eq!(writer.get(id).unwrap(), prior);
    assert!(matches!(
        writer.claim(&binding, NOW + 2).unwrap(),
        ClaimOutcome::Prior(_)
    ));
}

#[test]
fn separate_pilot_source_pins_port_without_changing_legacy_argv() {
    let fixture = Fixture::new();
    let pilot = NAME.parse().unwrap();
    let uid = fixture._scratch.0.metadata().unwrap().uid();
    let inventory = fixture._scratch.0.join("inventory");
    let source = LegacyEnrollmentSource::new_pilot(
        inventory.clone(),
        fixture.pins.clone(),
        uid,
        NOW,
        pilot,
        24004.try_into().unwrap(),
    )
    .unwrap();
    let node = NAME.parse().unwrap();
    let route =
        resolve_node_route(&source, user(1), &node, NodeIntent::OrdinaryExecution, NOW).unwrap();
    let plan = OpenSshPlan::prepare(&source, &route, user(1)).unwrap();
    assert_eq!(route.endpoint().ssh_port(), 24004);
    assert!(
        plan.arguments()
            .windows(2)
            .any(|args| args == ["-p", "24004"])
    );
    assert!(
        !fixture
            .plan()
            .unwrap()
            .arguments()
            .iter()
            .any(|arg| arg == "-p")
    );
    assert!(OpenSshPlan::prepare(&source, &fixture.route, user(1)).is_err());
    assert!(OpenSshPlan::prepare(&fixture.source, &route, user(1)).is_err());

    let changed = LegacyEnrollmentSource::new_pilot(
        inventory,
        fixture.pins.clone(),
        uid,
        NOW,
        node,
        24005.try_into().unwrap(),
    )
    .unwrap();
    assert!(OpenSshPlan::prepare(&changed, &route, user(1)).is_err());

    let contents = fs::read_to_string(&fixture.pins).unwrap();
    let pin = format!("{{{}", contents.trim_start_matches(r#"{"enabled":true,"#));
    let other = pin.replace(NAME, "gway-987654322");
    let shared = format!(r#"{{"enabled":true,"nodes":[{pin},{other}]}}"#);
    write(&fixture.pins, shared);
    assert!(fixture.plan().is_ok());
    assert!(OpenSshPlan::prepare(&source, &route, user(1)).is_err());
}

#[test]
fn watchtower_pilot_admission_is_explicit_and_fail_closed() {
    use remote_protocol::GatewayExecArgs;
    use remote_transport::{
        ExchangeError,
        watchtower::{ExecutionRoutes, RouteError, Submission},
    };

    let fixture = Fixture::new();
    let routes_dir = Scratch::new();
    let limit = std::num::NonZeroU32::new(8).unwrap();
    let mut writer =
        remote_ledger::WriterSession::create_gateway(&routes_dir.ledger(), limit, &[]).unwrap();
    let args = |extra: &str| {
        GatewayExecArgs::decode(format!(
            r#"{{"node":"{NAME}","request_id":"00000000000000000000000000000001","command":"exit 0"{extra}}}"#
        ).as_bytes()).unwrap()
    };
    let node = NAME.parse().unwrap();
    let mut routes = ExecutionRoutes::with_pilot(node);
    assert!(matches!(
        routes.submit(&fixture.source, user(1), &mut writer, args(""), NOW),
        Err(RouteError::Authority(AuthError::NodeRouteDenied))
    ));
    assert!(matches!(
        routes.submit(
            &fixture.source,
            user(1),
            &mut writer,
            args(r#","profile":"extended""#),
            NOW
        ),
        Err(RouteError::Exchange(ExchangeError::Unsupported))
    ));
    let read = authorize_core(
        &Credentials(format!("{:024x}", 1).parse().unwrap()),
        "synthetic-authority",
        CoreAccess::Read,
        NOW,
    )
    .unwrap();
    assert!(matches!(
        routes.submit(&fixture.source, read, &mut writer, args(""), NOW),
        Err(RouteError::Authority(AuthError::ScopeDenied))
    ));
    routes.close_pilot_admission();
    assert!(matches!(
        routes.submit(&fixture.source, user(1), &mut writer, args(""), NOW),
        Err(RouteError::Authority(AuthError::NodeRouteDenied))
    ));
    assert!(matches!(
        ExecutionRoutes::default().submit(&fixture.source, user(1), &mut writer, args(""), NOW),
        Ok(Submission::Python(_))
    ));
    drop(writer);
    let mut writer =
        remote_ledger::WriterSession::open_gateway(&routes_dir.ledger(), limit).unwrap();
    assert!(matches!(
        routes.submit(&fixture.source, user(1), &mut writer, args(""), NOW),
        Ok(Submission::PythonPrior(_))
    ));
    assert!(matches!(
        ExecutionRoutes::default().submit(&fixture.source, user(2), &mut writer, args(""), NOW),
        Err(RouteError::Authority(AuthError::RequestOwnershipMismatch))
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn real_pilot_client_submits_and_reconciles_over_dedicated_port() {
    use remote_auth::{
        CredentialId, CredentialRecord, CredentialScope, CredentialSnapshot, RequestKind,
        RequestOwner,
    };
    use remote_ledger::{
        HistoricalPythonOwner, LedgerState, PythonOwnership, RequestBinding, WriterSession,
    };
    use remote_protocol::{
        LegacyCursor, NodeObservation, RequestId, ResultObservation, ShellCommand, TerminalState,
    };
    use remote_transport::{Followup, PendingFollowup, PendingSubmit, SshCancel, StartOutcome};
    use std::{
        num::NonZeroU32,
        process::Command,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    let Some(directory) = std::env::var_os("GWAY_TEST_PILOT_CLIENT").map(PathBuf::from) else {
        return;
    };
    let cfg: serde_json::Value =
        serde_json::from_slice(&fs::read(directory.join("client-fixture.json")).unwrap()).unwrap();
    let node: remote_protocol::NodeId = cfg["node"].as_str().unwrap().parse().unwrap();
    let port = u16::try_from(cfg["port"].as_u64().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let key = cfg["host_key_sha256"].as_str().unwrap().parse().unwrap();

    struct FixtureCredential(CredentialId);
    impl CredentialSnapshot for FixtureCredential {
        fn authenticate_leaf(&self, presented: &str) -> Result<CredentialId, AuthError> {
            assert_eq!(presented, "synthetic-authority");
            Ok(self.0)
        }
        fn record(&self, id: CredentialId) -> Result<Option<CredentialRecord>, AuthError> {
            assert_eq!(id, self.0);
            Ok(Some(CredentialRecord {
                id,
                scope: CredentialScope::Execute,
                expires_at: i64::MAX,
                revoked: false,
                parent: None,
            }))
        }
        fn operator_binding(
            &self,
            _: CredentialId,
        ) -> Result<Option<remote_auth::PrincipalId>, AuthError> {
            Ok(None)
        }
    }

    let now = || {
        i64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs(),
        )
        .unwrap()
    };
    let stamp = Command::new("/bin/date")
        .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
        .output()
        .unwrap();
    assert!(stamp.status.success());
    let stamp = std::str::from_utf8(&stamp.stdout).unwrap().trim();
    let inventory = directory.join("inventory");
    write(
        &inventory,
        serde_json::to_vec(&serde_json::json!({
            "schema": 1, "source": "watchtower-enrollment-ledger", "generated_at": stamp,
            "nodes": [{
                "node": cfg["node"], "registered": true, "registration_state": "active",
                "identity_verified": true, "address": cfg["address"], "reachable": "reachable",
                "observed_at": stamp, "execute_eligible": true, "execute_available": false
            }]
        }))
        .unwrap(),
    );
    let pins = directory.join("pilot-pins");
    write(
        &pins,
        serde_json::to_vec(&serde_json::json!({
            "enabled": true, "node": cfg["node"], "ssh_host_alias": cfg["node"],
            "address": cfg["address"], "remote_user": cfg["login"],
            "identity_file": directory.join("client"), "known_hosts": directory.join("pilot-hosts"),
            "host_key_sha256": cfg["host_key_sha256"]
        }))
        .unwrap(),
    );
    let uid = directory.metadata().unwrap().uid();
    let mut current = |_: Instant| -> std::io::Result<_> {
        let principal = authorize_core(
            &FixtureCredential("000000000000000000000001".parse().unwrap()),
            "synthetic-authority",
            CoreAccess::Execute,
            now(),
        )
        .unwrap();
        let source = LegacyEnrollmentSource::new_pilot(
            inventory.clone(),
            pins.clone(),
            uid,
            now(),
            node.clone(),
            port,
        )
        .unwrap();
        Ok((source, principal))
    };
    let deadline = || Instant::now() + Duration::from_secs(10);
    let (source, principal) = current(deadline()).unwrap();
    let route = resolve_node_route(
        &source,
        principal,
        &node,
        NodeIntent::OrdinaryExecution,
        now(),
    )
    .unwrap();
    let id = RequestId::generate().unwrap();
    let binding = RequestBinding::execution(
        RequestOwner::from_trusted_ledger(
            id,
            principal.id(),
            node.clone(),
            key,
            RequestKind::OrdinaryExecution,
        ),
        &ShellCommand::new("printf private-client-canary".into()).unwrap(),
        None,
    )
    .unwrap();
    let record_limit = NonZeroU32::new(8).unwrap();
    let directory_path = directory.join("client-ledger");
    let historical = RequestId::generate().unwrap();
    let mut writer = WriterSession::create_gateway(
        &directory_path,
        record_limit,
        &[HistoricalPythonOwner {
            request_id: historical,
            principal: principal.id(),
            node: node.clone(),
        }],
    )
    .unwrap();
    writer.reserve(&binding, now(), now() + 60).unwrap();
    let ready = PendingSubmit::new(binding)
        .unwrap()
        .authenticate_openssh(
            route.clone(),
            &mut current,
            SshCancel::new().unwrap(),
            deadline(),
        )
        .unwrap();
    let StartOutcome::Claimed(claim) = ready.claim(&mut writer, now()).unwrap() else {
        panic!("first synthetic submission was already claimed");
    };
    assert_eq!(
        claim.send().persist(&mut writer, now()).unwrap().state(),
        LedgerState::Dispatched
    );
    let limit = Instant::now() + Duration::from_secs(5);
    loop {
        let (state, reply) =
            PendingFollowup::load(&writer, id, Followup::Result(LegacyCursor::new(0).unwrap()))
                .unwrap()
                .exchange_openssh(
                    route.clone(),
                    &mut current,
                    SshCancel::new().unwrap(),
                    deadline(),
                )
                .unwrap()
                .reconcile(&mut writer, now())
                .unwrap();
        if let LedgerState::Terminal(terminal) = state.state() {
            assert_eq!(terminal, TerminalState::Succeeded);
            assert!(
                matches!(reply.observation(), NodeObservation::Result(ResultObservation::Terminal {
                exit_code: Some(0), output, ..
            }) if output.stdout().is_empty() && output.stderr().is_empty())
            );
            break;
        }
        assert!(
            Instant::now() < limit,
            "pilot result did not become available"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    use remote_protocol::GatewayExecArgs;
    use remote_transport::watchtower::{ExecutionRoutes, RouteError, Submission};

    let mut routes = ExecutionRoutes::with_pilot(node.clone());
    let historical_args = GatewayExecArgs::decode(
        &serde_json::to_vec(&serde_json::json!({
            "node": node.as_str(),
            "request_id": historical.to_string(),
            "command": "exit 0",
        }))
        .unwrap(),
    )
    .unwrap();
    let Submission::PythonPrior(prior) = routes
        .submit(&source, principal, &mut writer, historical_args, now())
        .unwrap()
    else {
        panic!("a historical Python ID must stay with its original authority");
    };
    assert_eq!(prior.ownership(), PythonOwnership::Historical);

    let gateway_id = RequestId::generate().unwrap();
    let args = GatewayExecArgs::decode(
        serde_json::to_vec(&serde_json::json!({
            "node": node.as_str(),
            "request_id": gateway_id.to_string(),
            "command": "exit 0",
        }))
        .unwrap()
        .as_slice(),
    )
    .unwrap();
    let Submission::Rust(submit) = routes
        .submit(&source, principal, &mut writer, args.clone(), now())
        .unwrap()
    else {
        panic!("enabled pilot selected the Python path");
    };
    let ready = submit
        .authenticate_openssh(&mut current, SshCancel::new().unwrap(), deadline())
        .unwrap();
    let StartOutcome::Claimed(claim) = ready
        .reserve_then_claim(&mut writer, now(), now() + 60)
        .unwrap()
    else {
        panic!("new Watchtower request was already claimed");
    };
    // Simulate losing the dispatch evidence before the ledger commit.
    let _uncommitted = claim.send();
    drop(writer);
    let mut writer = WriterSession::open_gateway(&directory_path, record_limit).unwrap();
    assert!(matches!(
        ExecutionRoutes::default().submit(&source, principal, &mut writer, args.clone(), now()),
        Err(RouteError::Authority(AuthError::NodeRouteDenied))
    ));
    assert_eq!(
        writer.get(gateway_id).unwrap().unwrap().state(),
        LedgerState::Dispatching
    );
    let Submission::Rust(retry) = routes
        .submit(&source, principal, &mut writer, args, now())
        .unwrap()
    else {
        panic!("a Rust request cannot be redirected to Python");
    };
    let retry = retry
        .authenticate_openssh(&mut current, SshCancel::new().unwrap(), deadline())
        .unwrap();
    let StartOutcome::Prior(stored) = retry
        .reserve_then_claim(&mut writer, now(), now() + 60)
        .unwrap()
    else {
        panic!("a Watchtower retry won another claim");
    };
    assert_eq!(stored.state(), LedgerState::Dispatching);

    routes.close_pilot_admission();
    let result = Followup::Result(LegacyCursor::new(0).unwrap());
    assert!(matches!(
        routes.followup(&source, user(2), &writer, gateway_id, result, now()),
        Err(RouteError::Authority(AuthError::RequestOwnershipMismatch))
    ));
    let limit = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = routes
            .followup(&source, principal, &writer, gateway_id, result, now())
            .unwrap()
            .exchange_openssh(&mut current, SshCancel::new().unwrap(), deadline())
            .unwrap()
            .reconcile(&mut writer, now())
            .unwrap();
        if snapshot.state() == LedgerState::Terminal(TerminalState::Succeeded) {
            assert_eq!(snapshot.legacy_exit_code(), Some(0));
            break;
        }
        assert!(Instant::now() < limit, "lost receipt did not reconcile");
        std::thread::sleep(Duration::from_millis(20));
    }

    let routes = ExecutionRoutes::with_pilot(node.clone());
    let timeout_id = RequestId::generate().unwrap();
    let timeout_args = GatewayExecArgs::decode(
        &serde_json::to_vec(&serde_json::json!({
            "node": node.as_str(), "request_id": timeout_id.to_string(),
            "command": "/bin/sleep 90 & wait",
        }))
        .unwrap(),
    )
    .unwrap();
    let Submission::Rust(timeout) = routes
        .submit(&source, principal, &mut writer, timeout_args, now())
        .unwrap()
    else {
        panic!("timeout request missed the pilot");
    };
    let timeout = timeout
        .authenticate_openssh(&mut current, SshCancel::new().unwrap(), deadline())
        .unwrap();
    let StartOutcome::Claimed(claim) = timeout
        .reserve_then_claim(&mut writer, now(), now() + 90)
        .unwrap()
    else {
        panic!("timeout request was already claimed");
    };
    assert_eq!(
        claim.send().persist(&mut writer, now()).unwrap().state(),
        LedgerState::Dispatched
    );
    let limit = Instant::now() + Duration::from_secs(75);
    loop {
        let receipt = routes
            .followup(&source, principal, &writer, timeout_id, result, now())
            .unwrap()
            .exchange_openssh(&mut current, SshCancel::new().unwrap(), deadline())
            .unwrap()
            .reconcile(&mut writer, now())
            .unwrap();
        if receipt.state() == LedgerState::Terminal(TerminalState::TimedOut) {
            assert_eq!(receipt.legacy_exit_code(), None);
            break;
        }
        assert!(
            Instant::now() < limit,
            "native deadline did not terminate the request"
        );
        std::thread::sleep(Duration::from_millis(500));
    }

    let mut revoked: serde_json::Value =
        serde_json::from_slice(&fs::read(&inventory).unwrap()).unwrap();
    revoked["nodes"][0]["execute_eligible"] = serde_json::json!(false);
    write(&inventory, serde_json::to_vec(&revoked).unwrap());
    assert!(matches!(
        routes.followup(&source, principal, &writer, timeout_id, result, now()),
        Err(RouteError::Authority(AuthError::NodeNotEnrolled))
    ));
}
