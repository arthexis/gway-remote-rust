#![cfg(unix)]

use remote_auth::{
    AuthError, CoreAccess, CredentialId, CredentialRecord, CredentialScope, CredentialSnapshot,
    EnrollmentSnapshot, LegacyEnrollmentSource, NodeClass, NodeEnrollment, NodeIntent,
    ObservedPeer, PrincipalId, authorize_core, resolve_node_route,
};
use remote_protocol::NodeId;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const NOW: i64 = 1_767_225_600;
const STAMP: &str = "2026-01-01T00:00:00Z";
const MANAGED: &str = "gway-987654321";
const OTHER: &str = "gway-987654322";
const WINDOWS: &str = "test-win-r2d";
// Public legacy class discriminator. The test never connects to it.
const LEGACY_RELAY: &str = "ocpp-abb-1";
const ADDRESS: &str = "10.254.99.7";
const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const OTHER_KEY: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

struct Files {
    directory: PathBuf,
    inventory: PathBuf,
    pins: PathBuf,
    owner: u32,
}

impl Files {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().canonicalize().unwrap();
        let directory = loop {
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("r2d-fixture-{}-{sequence}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => break path,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create isolated fixture directory: {error}"),
            }
        };
        let files = Self {
            owner: fs::metadata(&directory).unwrap().uid(),
            inventory: directory.join("inventory.json"),
            pins: directory.join("pins.json"),
            directory,
        };
        files.write_inventory(&projection(vec![row(MANAGED, ADDRESS)]));
        files.write_pins(&files.single_pin(MANAGED, ADDRESS));
        files
    }

    fn pin(&self, name: &str, address: &str) -> Value {
        // These deliberately nonexistent files must never be opened.
        json!({
            "node": name,
            "address": address,
            "ssh_host_alias": name,
            "known_hosts": self.directory.join("absent-known-hosts"),
            "identity_file": self.directory.join("absent-identity-file"),
            "host_key_sha256": KEY,
            "remote_user": "fixture_user",
        })
    }

    fn single_pin(&self, name: &str, address: &str) -> Value {
        let mut pin = self.pin(name, address);
        pin["enabled"] = json!(true);
        pin
    }

    fn write_inventory(&self, value: &Value) {
        write(&self.inventory, &serde_json::to_vec(value).unwrap(), 0o640);
    }

    fn write_pins(&self, value: &Value) {
        write(&self.pins, &serde_json::to_vec(value).unwrap(), 0o640);
    }

    fn source(&self, now: i64) -> LegacyEnrollmentSource {
        LegacyEnrollmentSource::new(self.inventory.clone(), self.pins.clone(), self.owner, now)
    }

    fn resolve(&self, name: &str) -> Result<Option<NodeEnrollment>, AuthError> {
        self.source(NOW).resolve(&name.parse().unwrap())
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.directory).unwrap();
    }
}

fn mode(path: &Path, value: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(value)).unwrap();
}

fn write(path: &Path, bytes: &[u8], permissions: u32) {
    fs::write(path, bytes).unwrap();
    mode(path, permissions);
}

fn row(name: &str, address: &str) -> Value {
    json!({
        "node": name, "registered": true, "registration_state": "active",
        "identity_verified": true, "address": address,
        "reachable": "unknown", "observed_at": null,
        "execute_eligible": true, "execute_available": false,
        "operational_metadata": {"source": "synthetic annotation"}
    })
}

fn projection(rows: Vec<Value>) -> Value {
    json!({"schema": 1, "source": "watchtower-enrollment-ledger", "generated_at": STAMP, "nodes": rows})
}

fn enforces_unavailable(files: &Files) {
    assert_eq!(
        files.resolve(MANAGED),
        Err(AuthError::EnrollmentUnavailable)
    );
}

#[test]
fn legacy_single_and_multiple_pins_preserve_classes_without_reading_key_material() {
    let files = Files::new();
    let Some(NodeEnrollment::Attested {
        endpoint,
        class,
        identity_valid_until,
    }) = files.resolve(MANAGED).unwrap()
    else {
        panic!("expected managed enrollment");
    };
    assert_eq!(class, NodeClass::Managed);
    assert_eq!(endpoint.node().as_str(), MANAGED);
    assert_eq!(endpoint.address().to_string(), ADDRESS);
    assert_eq!(endpoint.host_key(), KEY.parse().unwrap());
    assert_eq!(identity_valid_until, NOW + 121);

    let mut windows = files.pin(WINDOWS, "10.254.99.9");
    windows["windows_providers"] = json!(true);
    files.write_pins(&json!({"enabled": true, "nodes": [
        files.pin(MANAGED, ADDRESS), files.pin(LEGACY_RELAY, "10.254.99.8"), windows
    ]}));
    files.write_inventory(&projection(vec![
        row(MANAGED, ADDRESS),
        row(LEGACY_RELAY, "10.254.99.8"),
        row(WINDOWS, "10.254.99.9"),
    ]));
    for (name, expected_class, address) in [
        (MANAGED, NodeClass::Managed, ADDRESS),
        (LEGACY_RELAY, NodeClass::RestrictedRelay, "10.254.99.8"),
        (WINDOWS, NodeClass::ProviderOnly, "10.254.99.9"),
    ] {
        let Some(NodeEnrollment::Attested {
            endpoint, class, ..
        }) = files.resolve(name).unwrap()
        else {
            panic!("expected synthetic enrollment {name}");
        };
        assert_eq!(class, expected_class);
        assert_eq!(endpoint.address().to_string(), address);
    }
    assert!(!files.directory.join("absent-known-hosts").exists());
    assert!(!files.directory.join("absent-identity-file").exists());
}

#[test]
fn projection_freshness_keeps_exact_legacy_age_and_clock_skew_boundaries() {
    let files = Files::new();
    let node = MANAGED.parse::<NodeId>().unwrap();
    for now in [NOW - 60, NOW, NOW + 120] {
        let Some(NodeEnrollment::Attested {
            identity_valid_until,
            ..
        }) = files.source(now).resolve(&node).unwrap()
        else {
            panic!("expected attestation at clock {now}");
        };
        assert_eq!(identity_valid_until, NOW + 121);
    }
    for now in [NOW - 61, NOW + 121] {
        assert_eq!(
            files.source(now).resolve(&node),
            Err(AuthError::EnrollmentUnavailable)
        );
    }
}

#[test]
fn schema_identity_and_duplicate_authority_fields_are_rejected() {
    let files = Files::new();
    let valid = projection(vec![row(MANAGED, ADDRESS)]);
    for (field, bad) in [
        ("schema", json!(2)),
        ("source", json!("untrusted-source")),
        ("generated_at", json!("2026-01-01T00:00:00")),
    ] {
        let mut candidate = valid.clone();
        candidate[field] = bad;
        files.write_inventory(&candidate);
        enforces_unavailable(&files);
    }
    for (field, bad) in [
        ("node", json!("bad--device")),
        ("registered", json!(false)),
        ("registration_state", json!("revoked")),
        ("identity_verified", json!(false)), // Contradicts execute_eligible=true.
        ("execute_available", json!(true)),
        ("reachable", json!("reachable")), // Missing observation.
        ("observed_at", json!(STAMP)),     // Contradicts unknown reachability.
        ("address", json!("not-an-ip")),
    ] {
        let mut candidate = valid.clone();
        candidate["nodes"][0][field] = bad;
        files.write_inventory(&candidate);
        enforces_unavailable(&files);
    }
    files.write_inventory(&projection(vec![
        row(MANAGED, ADDRESS),
        row(MANAGED, ADDRESS),
    ]));
    enforces_unavailable(&files);

    let inventory = serde_json::to_string(&valid).unwrap();
    let duplicated = inventory.replace(
        r#""identity_verified":true"#,
        r#""identity_verified":false,"identity_verified":true"#,
    );
    assert_ne!(duplicated, inventory);
    write(&files.inventory, duplicated.as_bytes(), 0o640);
    enforces_unavailable(&files);

    files.write_inventory(&valid);
    let pin = serde_json::to_string(&files.single_pin(MANAGED, ADDRESS)).unwrap();
    let duplicated = pin.replace(r#""enabled":true"#, r#""enabled":false,"enabled":true"#);
    assert_ne!(duplicated, pin);
    write(&files.pins, duplicated.as_bytes(), 0o640);
    enforces_unavailable(&files);

    let multi = json!({"enabled": true, "nodes": [files.pin(MANAGED, ADDRESS)]});
    let pin = serde_json::to_string(&multi).unwrap();
    let fingerprint = format!(r#""host_key_sha256":"{KEY}""#);
    let duplicated = pin.replace(
        &fingerprint,
        &format!(r#""host_key_sha256":"invalid",{fingerprint}"#),
    );
    assert_ne!(duplicated, pin);
    write(&files.pins, duplicated.as_bytes(), 0o640);
    enforces_unavailable(&files);
}

#[test]
fn disabled_missing_and_ineligible_records_cannot_become_attested() {
    let files = Files::new();
    let mut disabled = files.single_pin(MANAGED, ADDRESS);
    disabled["enabled"] = json!(false);
    files.write_pins(&disabled);
    assert_eq!(
        files.resolve(MANAGED),
        Ok(Some(NodeEnrollment::RegisteredOnly))
    );

    files.write_pins(&files.single_pin(OTHER, ADDRESS));
    assert_eq!(
        files.resolve(MANAGED),
        Ok(Some(NodeEnrollment::RegisteredOnly))
    );
    assert_eq!(files.resolve(OTHER), Ok(None));

    files.write_pins(&files.single_pin(MANAGED, ADDRESS));
    for identity_verified in [true, false] {
        let mut candidate = row(MANAGED, ADDRESS);
        candidate["identity_verified"] = json!(identity_verified);
        candidate["execute_eligible"] = json!(false);
        files.write_inventory(&projection(vec![candidate]));
        assert_eq!(
            files.resolve(MANAGED),
            Ok(Some(NodeEnrollment::RegisteredOnly))
        );
    }
}

#[test]
fn pin_metadata_and_inventory_address_must_match_the_legacy_contract() {
    let files = Files::new();
    let valid = files.single_pin(MANAGED, ADDRESS);
    for (field, bad) in [
        ("node", json!("bad--device")),
        ("ssh_host_alias", json!(OTHER)),
        ("host_key_sha256", json!(KEY.to_uppercase())),
        ("host_key_sha256", json!("short")),
        ("address", json!("invalid-ip")),
        ("remote_user", json!("BadUser")),
        ("known_hosts", json!("relative-synthetic-path")),
        ("identity_file", json!("relative-synthetic-path")),
        ("windows_providers", json!(true)), // Not a valid single-pin field.
    ] {
        let mut pin = valid.clone();
        pin[field] = bad;
        files.write_pins(&pin);
        enforces_unavailable(&files);
    }
    files.write_pins(&json!({"enabled": true, "nodes": []}));
    enforces_unavailable(&files);
    files.write_pins(&json!({"enabled": true, "nodes": [
        files.pin(MANAGED, ADDRESS), files.pin(MANAGED, ADDRESS)
    ]}));
    enforces_unavailable(&files);

    for flag in [json!(false), Value::Null, json!(true)] {
        let mut invalid_windows = files.pin(MANAGED, ADDRESS);
        invalid_windows["windows_providers"] = flag;
        files.write_pins(&json!({"enabled": true, "nodes": [invalid_windows]}));
        enforces_unavailable(&files);
    }
    files.write_pins(&files.single_pin(MANAGED, "192.0.2.7"));
    assert_eq!(files.resolve(MANAGED), Err(AuthError::InvalidEndpoint));
    files.write_pins(&files.single_pin(MANAGED, "10.254.99.8"));
    assert_eq!(files.resolve(MANAGED), Err(AuthError::PeerMismatch));
}

#[test]
fn protected_inputs_check_owner_modes_paths_and_byte_limits() {
    let files = Files::new();
    for (path, insecure_mode) in [(&files.inventory, 0o644), (&files.pins, 0o660)] {
        mode(path, insecure_mode);
        enforces_unavailable(&files);
        mode(path, 0o640);
    }
    mode(&files.pins, 0o644); // Legacy pin config may be world-readable but not writable.
    assert!(files.resolve(MANAGED).is_ok());
    mode(&files.directory, 0o770);
    enforces_unavailable(&files);
    mode(&files.directory, 0o700);

    let wrong_owner = LegacyEnrollmentSource::new(
        files.inventory.clone(),
        files.pins.clone(),
        files.owner ^ 1,
        NOW,
    );
    assert_eq!(
        wrong_owner.resolve(&MANAGED.parse().unwrap()),
        Err(AuthError::EnrollmentUnavailable)
    );

    let link = files.directory.join("inventory-link.json");
    symlink(&files.inventory, &link).unwrap();
    let linked_parent = files.directory.join("directory-link");
    symlink(&files.directory, &linked_parent).unwrap();
    for invalid in [
        link,
        linked_parent.join("inventory.json"),
        files.directory.join("missing.json"),
        PathBuf::from("relative.json"),
    ] {
        let source = LegacyEnrollmentSource::new(invalid, files.pins.clone(), files.owner, NOW);
        assert_eq!(
            source.resolve(&MANAGED.parse().unwrap()),
            Err(AuthError::EnrollmentUnavailable)
        );
    }

    let linked_pins = files.directory.join("pins-link.json");
    symlink(&files.pins, &linked_pins).unwrap();
    let source =
        LegacyEnrollmentSource::new(files.inventory.clone(), linked_pins, files.owner, NOW);
    assert_eq!(
        source.resolve(&MANAGED.parse().unwrap()),
        Err(AuthError::EnrollmentUnavailable)
    );

    for (path, limit) in [(&files.inventory, 131_072), (&files.pins, 4_096)] {
        let mut padded = fs::read(path).unwrap();
        padded.resize(limit, b' ');
        write(path, &padded, 0o640);
        assert!(matches!(
            files.resolve(MANAGED),
            Ok(Some(NodeEnrollment::Attested { .. }))
        ));
        padded.push(b' ');
        write(path, &padded, 0o640);
        enforces_unavailable(&files);
        padded.pop();
        write(path, &padded, 0o640);
    }
}

struct Caller(CredentialId);

impl CredentialSnapshot for Caller {
    fn authenticate_leaf(&self, _: &str) -> Result<CredentialId, AuthError> {
        Ok(self.0)
    }

    fn record(&self, id: CredentialId) -> Result<Option<CredentialRecord>, AuthError> {
        assert_eq!(id, self.0);
        Ok(Some(CredentialRecord {
            id,
            scope: CredentialScope::Execute,
            expires_at: NOW + 200,
            revoked: false,
            parent: None,
        }))
    }

    fn operator_binding(&self, _: CredentialId) -> Result<Option<PrincipalId>, AuthError> {
        Ok(None)
    }
}

#[test]
fn unknown_reachability_allows_routing_but_peer_recheck_reads_both_files_again() {
    let files = Files::new();
    let source = files.source(NOW);
    let node = MANAGED.parse().unwrap();
    let caller = Caller("0123456789abcdef01234567".parse().unwrap());
    let authorized = authorize_core(&caller, "opaque fixture", CoreAccess::Execute, NOW).unwrap();
    let route = resolve_node_route(
        &source,
        authorized,
        &node,
        NodeIntent::OrdinaryExecution,
        NOW,
    )
    .unwrap();
    let observed = ObservedPeer::from_verified_transport(route.endpoint().clone());
    assert!(
        route
            .clone()
            .authenticate_peer(&source, authorized, &observed, NOW)
            .is_ok()
    );

    let mut ineligible = row(MANAGED, ADDRESS);
    ineligible["execute_eligible"] = json!(false);
    files.write_inventory(&projection(vec![ineligible]));
    assert_eq!(
        route
            .clone()
            .authenticate_peer(&source, authorized, &observed, NOW),
        Err(AuthError::NodeNotEnrolled)
    );

    files.write_inventory(&projection(vec![row(MANAGED, ADDRESS)]));
    let mut rotated = files.single_pin(MANAGED, ADDRESS);
    rotated["host_key_sha256"] = json!(OTHER_KEY);
    files.write_pins(&rotated);
    assert_eq!(
        route.authenticate_peer(&source, authorized, &observed, NOW),
        Err(AuthError::PeerMismatch)
    );
}

#[test]
fn malformed_endpoint_details_only_reject_the_selected_pin() {
    let files = Files::new();
    let other_address = "10.254.99.8";
    files.write_inventory(&projection(vec![
        row(MANAGED, ADDRESS),
        row(OTHER, other_address),
    ]));
    let healthy = files.pin(MANAGED, ADDRESS);
    let valid_other = files.pin(OTHER, other_address);
    files.write_pins(&json!({"enabled": true, "nodes": [healthy, valid_other]}));
    let expected = files.resolve(MANAGED).unwrap();
    assert!(matches!(expected, Some(NodeEnrollment::Attested { .. })));
    assert!(matches!(
        files.resolve(OTHER),
        Ok(Some(NodeEnrollment::Attested { .. }))
    ));

    for (field, invalid, error) in [
        (
            "host_key_sha256",
            json!("malformed"),
            AuthError::EnrollmentUnavailable,
        ),
        (
            "address",
            json!("not-an-ip"),
            AuthError::EnrollmentUnavailable,
        ),
        ("address", json!(123), AuthError::EnrollmentUnavailable),
        ("address", json!("192.0.2.7"), AuthError::InvalidEndpoint),
        (
            "identity_file",
            json!("relative-fixture-path"),
            AuthError::EnrollmentUnavailable,
        ),
        (
            "remote_user",
            json!(false),
            AuthError::EnrollmentUnavailable,
        ),
        (
            "windows_providers",
            json!(true),
            AuthError::EnrollmentUnavailable,
        ),
    ] {
        let mut malformed = valid_other.clone();
        malformed[field] = invalid;
        files.write_pins(&json!({"enabled": true, "nodes": [malformed, healthy]}));
        assert_eq!(
            files.resolve(MANAGED),
            Ok(expected.clone()),
            "unselected {field}"
        );
        assert_eq!(files.resolve(OTHER), Err(error), "selected {field}");
    }
}

#[test]
fn alias_conflicts_and_duplicate_node_names_still_reject_the_shared_config() {
    let files = Files::new();
    let other_address = "10.254.99.8";
    files.write_inventory(&projection(vec![
        row(MANAGED, ADDRESS),
        row(OTHER, other_address),
    ]));
    let healthy = files.pin(MANAGED, ADDRESS);
    let other = files.pin(OTHER, other_address);
    let mut alias_conflict = other.clone();
    alias_conflict["ssh_host_alias"] = json!(MANAGED);
    let mut invalid_provider_shape = other.clone();
    invalid_provider_shape["windows_providers"] = json!(false);

    for (label, pins) in [
        ("conflicting alias", vec![healthy.clone(), alias_conflict]),
        (
            "duplicate node",
            vec![healthy.clone(), other.clone(), other],
        ),
        (
            "invalid provider flag shape",
            vec![healthy, invalid_provider_shape],
        ),
    ] {
        files.write_pins(&json!({"enabled": true, "nodes": pins}));
        for node in [MANAGED, OTHER] {
            assert_eq!(
                files.resolve(node),
                Err(AuthError::EnrollmentUnavailable),
                "{label}: {node}"
            );
        }
    }
}
