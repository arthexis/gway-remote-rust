use remote_protocol::{
    BootstrapArchitecture, BootstrapManifest, BootstrapObservation, BootstrapRefusal,
    BootstrapTarget, CommitSha, Sha256Digest, qualify_remote_only,
};
use serde_json::{Value, json};

fn manifest() -> Value {
    json!({
        "schema_version": 1,
        "profile": "remote-only",
        "implementation": "rust",
        "recipe": "remote-only-rust-v1",
        "platform": "linux",
        "architecture": "aarch64",
        "revision": "a".repeat(40),
        "package_sha256": "b".repeat(64),
    })
}
fn decode(value: &Value) -> Result<BootstrapManifest, BootstrapRefusal> {
    BootstrapManifest::decode(&serde_json::to_vec(value).unwrap())
}
fn fixture() -> (BootstrapTarget, BootstrapObservation) {
    let target = BootstrapTarget {
        node: "fixture-node".parse().unwrap(),
        enrollment_fingerprint: Sha256Digest::from_bytes([3; 32]),
    };
    let observed = BootstrapObservation {
        node: target.node.clone(),
        enrollment_fingerprint: target.enrollment_fingerprint,
        existing_connectivity_verified: true,
        architecture: BootstrapArchitecture::Aarch64,
        revision: "a".repeat(40).parse::<CommitSha>().unwrap(),
        package_sha256: "b".repeat(64).parse().unwrap(),
        existing_receiver_preserved: true,
        separate_installation_verified: true,
        recovery_verified: true,
    };
    (target, observed)
}

#[test]
fn fixed_recipe_does_not_admit_other_profiles_platforms_or_untrusted_inputs() {
    assert!(decode(&manifest()).is_ok());
    for (key, value) in [
        ("profile", json!("remote-wireguard")),
        ("implementation", json!("python")),
        ("recipe", json!("remote-only-v1")),
        ("platform", json!("windows")),
        ("schema_version", json!(2)),
        ("architecture", json!("unknown")),
        ("command", json!("not permitted")),
        ("url", json!("not permitted")),
        ("token", json!("not permitted")),
    ] {
        let mut data = manifest();
        data[key] = value;
        assert!(decode(&data).is_err(), "{key}");
    }
    let duplicate = serde_json::to_string(&manifest()).unwrap().replace(
        "\"schema_version\":1",
        "\"schema_version\":1,\"schema_version\":1",
    );
    assert!(BootstrapManifest::decode(duplicate.as_bytes()).is_err());
    assert!(BootstrapManifest::decode(&vec![b'x'; 4097]).is_err());
}

#[test]
fn isolated_lab_qualification_binds_exact_reviewed_artifact_and_target() {
    let manifest = decode(&manifest()).unwrap();
    let (target, observed) = fixture();
    assert_eq!(
        qualify_remote_only(&manifest, &target, &observed)
            .unwrap()
            .revision(),
        manifest.revision()
    );
    let mut wrong = observed.clone();
    wrong.package_sha256 = Sha256Digest::from_bytes([2; 32]);
    assert_eq!(
        qualify_remote_only(&manifest, &target, &wrong),
        Err(BootstrapRefusal::ArtifactMismatch)
    );
    wrong = observed.clone();
    wrong.node = "other-fixture".parse().unwrap();
    assert_eq!(
        qualify_remote_only(&manifest, &target, &wrong),
        Err(BootstrapRefusal::EnrollmentMismatch)
    );
    wrong = observed.clone();
    wrong.architecture = BootstrapArchitecture::X86_64;
    assert_eq!(
        qualify_remote_only(&manifest, &target, &wrong),
        Err(BootstrapRefusal::ArchitectureMismatch)
    );
    wrong = observed;
    wrong.enrollment_fingerprint = Sha256Digest::from_bytes([4; 32]);
    assert_eq!(
        qualify_remote_only(&manifest, &target, &wrong),
        Err(BootstrapRefusal::EnrollmentMismatch)
    );
}
#[test]
fn no_connection_no_isolation_or_recovery_never_qualifies() {
    let manifest = decode(&manifest()).unwrap();
    let (target, observed) = fixture();
    let mut missing = observed.clone();
    missing.existing_connectivity_verified = false;
    assert_eq!(
        qualify_remote_only(&manifest, &target, &missing),
        Err(BootstrapRefusal::UnknownConnectivity)
    );
    missing = observed.clone();
    missing.existing_receiver_preserved = false;
    assert_eq!(
        qualify_remote_only(&manifest, &target, &missing),
        Err(BootstrapRefusal::IsolationUnverified)
    );
    missing = observed.clone();
    missing.separate_installation_verified = false;
    assert_eq!(
        qualify_remote_only(&manifest, &target, &missing),
        Err(BootstrapRefusal::IsolationUnverified)
    );
    missing = observed;
    missing.recovery_verified = false;
    assert_eq!(
        qualify_remote_only(&manifest, &target, &missing),
        Err(BootstrapRefusal::RecoveryUnverified)
    );
}
