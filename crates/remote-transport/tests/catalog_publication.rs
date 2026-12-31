use remote_auth::{
    AuthError, AuthenticatedNodeCall, CoreAccess, CredentialId, CredentialRecord, CredentialScope,
    CredentialSnapshot, EnrollmentSnapshot, NodeClass, NodeEnrollment, NodeIntent, ObservedPeer,
    PinnedEndpoint, PrincipalId, authorize_core, resolve_node_route,
};
use remote_ledger::{
    CatalogProjection, ProjectionChange, ProjectionError, WriterByteBudget, WriterSession,
};
use remote_protocol::{NodeId, ProviderManifest};
use remote_transport::{publish_catalog, receive_catalog};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read},
    num::{NonZeroU32, NonZeroU64},
    path::PathBuf,
    sync::Barrier,
    time::{SystemTime, UNIX_EPOCH},
};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "gway-catalog-projection-{}-{time}",
            std::process::id()
        ));
        let mut dir = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dir.mode(0o700);
        }
        dir.create(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Lab(PinnedEndpoint);
impl CredentialSnapshot for Lab {
    fn authenticate_leaf(&self, _: &str) -> Result<CredentialId, AuthError> {
        "000000000000000000000001".parse()
    }
    fn record(&self, id: CredentialId) -> Result<Option<CredentialRecord>, AuthError> {
        Ok(Some(CredentialRecord {
            id,
            scope: CredentialScope::Execute,
            expires_at: 300,
            revoked: false,
            parent: None,
        }))
    }
    fn operator_binding(&self, _: CredentialId) -> Result<Option<PrincipalId>, AuthError> {
        "000000000000000000000002".parse().map(Some)
    }
}
impl EnrollmentSnapshot for Lab {
    fn resolve(&self, node: &NodeId) -> Result<Option<NodeEnrollment>, AuthError> {
        Ok((node == self.0.node()).then(|| NodeEnrollment::Attested {
            endpoint: self.0.clone(),
            class: NodeClass::Managed,
            identity_valid_until: 300,
        }))
    }
}

fn endpoint(node: &str, byte: char) -> PinnedEndpoint {
    PinnedEndpoint::new(
        node.parse().unwrap(),
        "10.254.99.42".parse().unwrap(),
        byte.to_string().repeat(64).parse().unwrap(),
    )
    .unwrap()
}

fn call(node: &str, byte: char) -> AuthenticatedNodeCall {
    let lab = Lab(endpoint(node, byte));
    let principal = authorize_core(&lab, "synthetic", CoreAccess::Read, 100).unwrap();
    let route =
        resolve_node_route(&lab, principal, lab.0.node(), NodeIntent::ProviderRead, 100).unwrap();
    assert!(
        route
            .clone()
            .authenticate_peer(
                &lab,
                principal,
                &ObservedPeer::from_verified_transport(endpoint(
                    node,
                    if byte == 'a' { 'b' } else { 'a' }
                )),
                100
            )
            .is_err()
    );
    route
        .authenticate_peer(
            &lab,
            principal,
            &ObservedPeer::from_verified_transport(lab.0.clone()),
            100,
        )
        .unwrap()
}

fn manifest(revision: char) -> ProviderManifest {
    ProviderManifest::decode(&serde_json::to_vec(&json!({
        "schema_version":1,"source_id":"sample","revision":revision.to_string().repeat(40),
        "transport":{"type":"stdio","executable":"/opt/sample/current/bin/provider",
            "argv":["/opt/sample/current/bin/provider","synthetic_private_arg"],"executable_sha256":"a".repeat(64)},
        "tools":[{"name":"status","description":format!("Revision {revision}"),"inputSchema":{"type":"object"}}],
    })).unwrap()).unwrap()
}

struct Interrupted<'a>(Option<&'a [u8]>);
impl Read for Interrupted<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.take().map_or_else(
            || Err(io::ErrorKind::ConnectionReset.into()),
            |mut bytes| bytes.read(buffer),
        )
    }
}

#[test]
fn authenticated_catalog_delivery_reconnects_with_atomic_history_and_tombstones() {
    let node = Scratch::new();
    let gateway = Scratch::new();
    let path = node.0.join("ledger.sqlite");
    let destination = gateway.0.join("projection.sqlite");
    let limit = NonZeroU64::new(32 * 1024 * 1024).unwrap();
    let mut writer = WriterSession::create_catalog(
        &path,
        NonZeroU32::new(32).unwrap(),
        WriterByteBudget {
            admission_bytes: limit.get() / 2,
            database_bytes: limit.get(),
            spare_bytes: limit,
        },
    )
    .unwrap();
    let id = writer.ledger_id();
    let peer = call("lab-one", 'a');
    let mut receiver = CatalogProjection::create(&destination).unwrap();
    let evidence = || Ok("synthetic_private_evidence".to_owned());
    writer
        .register_provider(&manifest('a'), 0, 100, evidence)
        .unwrap();
    let mut first = Vec::new();
    assert_eq!(publish_catalog(&path, limit, &mut first).unwrap(), 1);
    for unavailable in [
        "synthetic_private_arg",
        "synthetic_private_evidence",
        "/opt/sample",
    ] {
        assert!(!String::from_utf8_lossy(&first).contains(unavailable));
    }
    assert!(receive_catalog(&mut receiver, &peer, id, Interrupted(Some(&first)), None).is_err());
    assert!(receiver.current(&peer, id).unwrap().is_none());
    assert!(receive_catalog(&mut receiver, &peer, id, first.as_slice(), Some("invalid")).is_err());
    assert_eq!(
        receive_catalog(&mut receiver, &peer, id, first.as_slice(), None),
        Ok(ProjectionChange::Installed(1))
    );
    assert_eq!(
        receive_catalog(
            &mut receiver,
            &peer,
            id,
            first.as_slice(),
            Some("00-0123456789abcdef0123456789abcdef-0123456789abcdef-01")
        ),
        Ok(ProjectionChange::Unchanged(1))
    );
    assert!(matches!(
        receiver.current(&call("lab-one", 'b'), id),
        Err(ProjectionError::Binding)
    ));
    assert_eq!(
        receive_catalog(
            &mut receiver,
            &call("lab-two", 'b'),
            id,
            first.as_slice(),
            None
        ),
        Err(ProjectionError::Binding)
    );
    let wrong_pin = "0123456789abcdef0123456789abcdef".parse().unwrap();
    assert_eq!(
        receive_catalog(&mut receiver, &peer, wrong_pin, first.as_slice(), None),
        Err(ProjectionError::Binding)
    );
    let mut invalid: Value = serde_json::from_slice(&first).unwrap();
    invalid["sources"][0]["tools"][0]["argv"] = json!(["unwanted"]);
    assert!(
        receive_catalog(
            &mut receiver,
            &peer,
            id,
            serde_json::to_vec(&invalid).unwrap().as_slice(),
            None
        )
        .is_err()
    );

    writer.withdraw_provider("sample", 1, 110).unwrap();
    let mut withdrawn = Vec::new();
    assert_eq!(publish_catalog(&path, limit, &mut withdrawn).unwrap(), 2);
    let mut another = CatalogProjection::open(&destination).unwrap();
    let barrier = Barrier::new(2);
    let pair = std::thread::scope(|scope| {
        let left = scope.spawn(|| {
            barrier.wait();
            receive_catalog(&mut receiver, &peer, id, withdrawn.as_slice(), None)
        });
        barrier.wait();
        let right = receive_catalog(&mut another, &peer, id, withdrawn.as_slice(), None);
        (left.join().unwrap(), right)
    });
    assert!(matches!(
        pair,
        (
            Ok(ProjectionChange::Installed(2)),
            Ok(ProjectionChange::Unchanged(2))
        ) | (
            Ok(ProjectionChange::Unchanged(2)),
            Ok(ProjectionChange::Installed(2))
        )
    ));
    assert_eq!(
        receiver
            .current(&peer, id)
            .unwrap()
            .unwrap()
            .active_sources()
            .count(),
        0
    );
    drop(receiver);
    drop(another);

    let mut receiver = CatalogProjection::open(&destination).unwrap();
    assert_eq!(
        receive_catalog(&mut receiver, &peer, id, first.as_slice(), None),
        Err(ProjectionError::Stale)
    );
    writer
        .register_provider(&manifest('b'), 2, 120, evidence)
        .unwrap();
    let mut next = Vec::new();
    assert_eq!(publish_catalog(&path, limit, &mut next).unwrap(), 3);
    assert_eq!(
        receive_catalog(&mut receiver, &peer, id, next.as_slice(), None),
        Ok(ProjectionChange::Installed(3))
    );
    let snapshot = receiver.current(&peer, id).unwrap().unwrap();
    assert_eq!(
        snapshot.active_sources().next().unwrap()["tools"][0]["description"],
        "Revision b"
    );
    let mut conflicting: Value = serde_json::from_slice(&next).unwrap();
    conflicting["sources"][0]["tools"][0]["description"] = json!("Different");
    assert_eq!(
        receive_catalog(
            &mut receiver,
            &peer,
            id,
            serde_json::to_vec(&conflicting).unwrap().as_slice(),
            None
        ),
        Err(ProjectionError::Conflict)
    );
    // A global epoch bump cannot cover a rewritten or missing source.
    conflicting["epoch"] = json!(5);
    conflicting["sources"].as_array_mut().unwrap().push(json!({
        "source_id":"second","generation":2,"active":false,"tools":[],
    }));
    assert!(matches!(
        receive_catalog(
            &mut receiver,
            &peer,
            id,
            serde_json::to_vec(&conflicting).unwrap().as_slice(),
            None
        ),
        Err(ProjectionError::Wire(_))
    ));
    conflicting["sources"].as_array_mut().unwrap().remove(0);
    conflicting["epoch"] = json!(5);
    conflicting["sources"][0]["generation"] = json!(5);
    assert!(matches!(
        receive_catalog(
            &mut receiver,
            &peer,
            id,
            serde_json::to_vec(&conflicting).unwrap().as_slice(),
            None
        ),
        Err(ProjectionError::Wire(_))
    ));
    let oversized = vec![b' '; remote_protocol::MAX_CATALOG_BYTES + 1];
    assert!(matches!(
        receive_catalog(&mut receiver, &peer, id, oversized.as_slice(), None),
        Err(ProjectionError::Wire(_))
    ));
    assert_eq!(
        receiver
            .current(&peer, id)
            .unwrap()
            .unwrap()
            .canonical_bytes(),
        next
    );
}
