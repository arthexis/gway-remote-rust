use std::process::Command;

#[test]
fn demand_audit_cli_emits_no_stdout_or_input_path_on_failure() {
    let output = Command::new(env!("CARGO_BIN_EXE_gway-node-exec-demand-audit"))
        .args(["private-relative-path", "2026-12-01", "2026-12-29"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("no aggregate emitted"));
    assert!(!stderr.contains("private-relative-path"));
}

#[cfg(target_os = "linux")]
#[test]
fn demand_audit_cli_custody_failure_hides_inputs_and_stdout() {
    let output = Command::new(env!("CARGO_BIN_EXE_gway-node-exec-demand-audit"))
        .args([
            "--custody",
            "private-manifest",
            "private-snapshot",
            "private-output",
            "2026-12-01",
            "2026-12-29",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        !String::from_utf8(output.stderr)
            .unwrap()
            .contains("private-manifest")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn demand_audit_cli_approved_job_refuses_untrusted_grant_and_path_overrides() {
    for args in [
        vec!["--approved-job", "private-grant"],
        vec!["--approved-job", "private-grant", "private-override"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_gway-node-exec-demand-audit"))
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(!error.contains("private-grant"));
        assert!(!error.contains("private-override"));
    }
}
