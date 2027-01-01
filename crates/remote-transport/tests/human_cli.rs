use std::process::{Command, Output};

fn call(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gway-remote"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn actual_help_and_completion_use_the_same_command_tree() {
    let help = call(&["provider", "--help"]);
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    for operation in [
        "validate",
        "init",
        "list",
        "status",
        "register",
        "unregister",
        "upgrade",
    ] {
        assert!(help.contains(operation));
    }
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let result = call(&["completions", shell, "-M"]);
        assert!(result.status.success());
        assert!(
            String::from_utf8(result.stdout)
                .unwrap()
                .contains("gway-remote")
        );
    }
    assert!(!call(&["completions", "bash", "-j"]).status.success());
    assert!(
        !call(&["deploy", "example/not-implemented"])
            .status
            .success()
    );
}

#[test]
fn positional_and_named_inputs_are_equivalent_and_duplicates_are_rejected() {
    let first = call(&["provider", "validate", "does-not-exist.json", "-j"]);
    let second = call(&[
        "-j",
        "provider",
        "validate",
        "--manifest",
        "does-not-exist.json",
    ]);
    assert!(!first.status.success());
    assert_eq!(first.stderr, second.stderr);
    assert!(first.stdout.is_empty() && second.stdout.is_empty());
    let duplicate = call(&[
        "provider",
        "validate",
        "private-one",
        "--manifest",
        "private-two",
        "-j",
    ]);
    assert!(!duplicate.status.success());
    let diagnostic = String::from_utf8(duplicate.stderr).unwrap();
    assert!(!diagnostic.contains("private-one") && !diagnostic.contains("private-two"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&diagnostic).unwrap()["code"],
        "provider_usage"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn global_no_mutate_is_effective_and_timing_does_not_pollute_stdout() {
    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "gway-clap-refusal-{}-{suffix}.sqlite",
        std::process::id()
    ));
    let path_str = path.to_str().unwrap();
    for args in [
        vec!["-M", "provider", "init", "--ledger", path_str, "-j"],
        vec!["provider", "-M", "init", "--ledger", path_str, "-j"],
        vec!["provider", "init", "--ledger", path_str, "-j", "-M"],
    ] {
        let refused = call(&args);
        assert!(!refused.status.success());
        assert!(refused.stdout.is_empty());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&refused.stderr).unwrap()["code"],
            "provider_mutation_disabled"
        );
        assert!(!path.exists());
    }
    let timed = call(&["provider", "list", "--ledger", path_str, "-t", "-j", "-M"]);
    assert!(!timed.status.success());
    assert!(timed.stdout.is_empty());
    assert!(
        String::from_utf8(timed.stderr)
            .unwrap()
            .contains("provider list: ")
    );
    assert!(!path.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn pretty_and_json_list_read_the_same_empty_catalog_without_writes() {
    use std::os::unix::fs::DirBuilderExt;
    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("gway-clap-list-{}-{suffix}", std::process::id()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let path = root.join("ledger.sqlite");
    let path_str = path.to_str().unwrap();
    assert!(
        call(&["provider", "init", "--ledger", path_str, "-j"])
            .status
            .success()
    );
    let before = std::fs::read(&path).unwrap();
    let pretty = call(&["provider", "list", "--ledger", path_str, "-M"]);
    assert!(pretty.status.success());
    assert!(
        String::from_utf8(pretty.stdout)
            .unwrap()
            .contains("Provider")
    );
    let machine = call(&["provider", "list", "--ledger", path_str, "-M", "-j", "-t"]);
    assert!(machine.status.success());
    let report: serde_json::Value = serde_json::from_slice(&machine.stdout).unwrap();
    assert_eq!(report["providers"], serde_json::json!([]));
    assert_eq!(report["changed"], false);
    assert!(
        String::from_utf8(machine.stderr)
            .unwrap()
            .contains("provider list: ")
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    std::fs::remove_dir_all(root).unwrap();
}
