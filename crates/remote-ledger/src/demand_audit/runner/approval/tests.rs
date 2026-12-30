use super::*;

fn fixture() -> (Value, Vec<u8>) {
    let bytes = serde_json::to_vec(&json!({
        "backup_ref": "1".repeat(32),
        "cutoff_utc": "2026-12-29T00:00:00Z",
        "snapshot_bytes": 4096,
        "snapshot_sha256": "2".repeat(64),
        "source_schema": SCHEMA,
        "version": 1,
    }))
    .unwrap();
    (
        json!({
            "artifact_commit": "3".repeat(40),
            "artifact_sha256": "4".repeat(64),
            "destination": "/fixture/job/reports",
            "end_utc_exclusive": "2026-12-29",
            "expires_utc": "2026-12-29T18:00:00Z",
            "job_ref": "5".repeat(32),
            "manifest": "/fixture/custody/manifest.json",
            "manifest_sha256": Sha256Digest::from_bytes(Sha256::digest(&bytes).into()),
            "not_before_utc": "2026-12-29T12:00:00Z",
            "purpose": PURPOSE,
            "runner_uid": 1000,
            "snapshot": "/fixture/immutable/requests.sqlite",
            "start_utc": "2026-11-01",
            "version": 1,
        }),
        bytes,
    )
}

fn parse(value: &Value) -> Result<Grant, RunnerError> {
    Grant::parse(&serde_json::to_vec(value).unwrap())
}

#[test]
fn demand_audit_approval_binds_uid_time_artifact_and_exact_manifest() {
    let (fixture, manifest) = fixture();
    let grant = parse(&fixture).unwrap();
    assert!(grant.authorize(1000, grant.not_before).is_ok());
    assert_eq!(
        grant.authorize(1001, grant.not_before),
        Err(RunnerError::Authorization)
    );
    assert_eq!(
        grant.authorize(1000, grant.not_before - time::Duration::microseconds(1)),
        Err(RunnerError::Authorization)
    );
    assert_eq!(
        grant.authorize(1000, grant.expires),
        Err(RunnerError::Authorization)
    );
    assert!(
        grant
            .verify_artifact("4".repeat(64).parse().unwrap())
            .is_ok()
    );
    assert_eq!(
        grant.verify_artifact("0".repeat(64).parse().unwrap()),
        Err(RunnerError::Authorization)
    );
    assert!(grant.bound_manifest(&manifest).is_ok());
    let mut alternate = manifest.clone();
    alternate.push(b'\n'); // Still a valid manifest, but outside this approval.
    assert!(Manifest::parse(&alternate).is_ok());
    assert_eq!(
        grant.bound_manifest(&alternate).err(),
        Some(RunnerError::Authorization)
    );
    let fields = grant.provenance.report_fields().to_string();
    assert!(fields.contains("artifact_sha256"));
    assert!(!fields.contains("/fixture"));
    assert!(!fields.contains("manifest"));
}

#[test]
fn demand_audit_approval_rejects_scope_overrides_and_non_canonical_grants() {
    let (valid, _) = fixture();
    for (field, invalid) in [
        ("runner_uid", json!(0)),
        ("purpose", json!("arbitrary_job")),
        ("manifest", json!("relative/path")),
        ("snapshot", json!("/path/with\0nul")),
        ("start_utc", json!("2026-01-01")),
        ("expires_utc", json!("2026-12-29T12:00:00Z")),
        ("not_before_utc", json!("2026-12-29T13:00:00+01:00")),
    ] {
        let mut input = valid.clone();
        input[field] = invalid;
        assert_eq!(
            parse(&input).err(),
            Some(RunnerError::Authorization),
            "{field}"
        );
    }
    let mut input = valid.clone();
    input["command"] = json!("private shell payload");
    assert_eq!(parse(&input).err(), Some(RunnerError::Authorization));
    assert_eq!(
        Grant::parse(&serde_json::to_vec_pretty(&valid).unwrap()).err(),
        Some(RunnerError::Authorization)
    );
    let bytes = format!("{{\"version\":1,{}", &valid.to_string()[1..]);
    assert_eq!(
        Grant::parse(bytes.as_bytes()).err(),
        Some(RunnerError::Authorization)
    );
}

#[test]
fn demand_audit_approval_refuses_writable_source_mount() {
    // The same temporary volume used by the SQLite fixtures must be writable.
    assert_eq!(
        require_read_only_mount(&std::env::temp_dir()),
        Err(RunnerError::Custody)
    );
}

#[test]
fn demand_audit_approval_expires_or_is_revoked_during_scan_and_at_commit() {
    use super::super::tests::{Temp, snapshot};

    for stop in [ApprovalPhase::ScanPage, ApprovalPhase::Publish] {
        for revoke in [false, true] {
            let input = Temp::new();
            let output = Temp::new();
            let (source, mut manifest) = snapshot(&input.0);
            {
                let mut db = rusqlite::Connection::open(&source).unwrap();
                let tx = db.transaction().unwrap();
                tx.execute_batch(
                    "WITH RECURSIVE n(i) AS
                    (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<300)
                    INSERT INTO requests SELECT '2026-12-28T20:00:00Z',
                        'succeeded', 'git status && gh status' FROM n;",
                )
                .unwrap();
                tx.commit().unwrap();
            }
            let before = fs::read(&source).unwrap();
            manifest.bytes = before.len() as u64;
            manifest.digest = Sha256Digest::from_bytes(Sha256::digest(&before).into());
            let (fields, _) = fixture();
            let raw = serde_json::to_vec(&fields).unwrap();
            let grant = Grant::parse(&raw).unwrap();
            let pages = std::cell::Cell::new(0);
            let result = execute_with_approval(
                &manifest,
                &source,
                &output.0,
                grant.start,
                grant.end,
                Some(&grant.provenance),
                |phase| {
                    if phase == ApprovalPhase::ScanPage {
                        pages.set(pages.get() + 1);
                    }
                    let stop_now =
                        phase == stop && (phase == ApprovalPhase::Publish || pages.get() == 2);
                    let now = if stop_now && !revoke {
                        grant.expires
                    } else {
                        grant.not_before
                    };
                    let current = if stop_now && revoke {
                        &[][..]
                    } else {
                        raw.as_slice()
                    };
                    grant.authorize_current(grant.uid, now, &raw, current)
                },
            );
            assert_eq!(
                result,
                Err(RunnerError::Authorization),
                "{stop:?}, revoke={revoke}"
            );
            assert_eq!(fs::read(&source).unwrap(), before);
            assert!(!output.0.join(RESULT).exists());
            if stop == ApprovalPhase::ScanPage {
                assert_eq!(pages.get(), 2);
                assert!(!output.0.join(PENDING).exists());
            } else {
                assert!(pages.get() >= 3);
                assert!(output.0.join(PENDING).is_file());
            }
        }
    }
}
