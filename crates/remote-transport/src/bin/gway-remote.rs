//! Local provider validation and explicit offline catalog administration.
use clap::{CommandFactory, Parser};
use remote_protocol::{MAX_MANIFEST_BYTES, ProviderManifest, ProviderScope, ProviderTraceContext};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    process::ExitCode,
};

#[cfg(target_os = "linux")]
#[path = "gway-remote/provider_artifact.rs"]
mod provider_artifact;
#[cfg(target_os = "linux")]
#[path = "gway-remote/provider_registry.rs"]
mod provider_registry;

#[path = "gway-remote/cli.rs"]
mod cli;

struct Options {
    manifest: OsString,
    json: bool,
}

fn options(mut args: impl Iterator<Item = OsString>) -> Result<Options, &'static str> {
    if args.next().is_none_or(|a| a != "provider") || args.next().is_none_or(|a| a != "validate") {
        return Err("provider_usage");
    }
    let (mut manifest, mut json, mut no_mutate, mut trace_seen) = (None, false, false, false);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-j" | "--json") if !json => json = true,
            Some("-M" | "--no-mutate") if !no_mutate => no_mutate = true,
            Some("--manifest") if manifest.is_none() => {
                manifest = Some(args.next().ok_or("provider_usage")?);
            }
            Some("--traceparent") if !trace_seen => {
                let value = args.next().ok_or("provider_usage")?;
                ProviderTraceContext::parse(value.to_str().ok_or("provider_trace_context")?)
                    .map_err(|error| error.code())?;
                trace_seen = true;
            }
            Some(flag) if flag != "-" && flag.starts_with('-') => return Err("provider_usage"),
            _ if manifest.is_none() => manifest = Some(arg),
            _ => return Err("provider_usage"),
        }
    }
    Ok(Options {
        manifest: manifest.ok_or("provider_usage")?,
        json,
    })
}

fn bounded_read(source: impl Read) -> Result<Vec<u8>, &'static str> {
    let mut raw = Vec::new();
    source
        .take(MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "provider_manifest_read")?;
    if raw.len() > MAX_MANIFEST_BYTES {
        return Err("provider_manifest_size");
    }
    Ok(raw)
}

fn read_manifest(name: &OsString) -> Result<Vec<u8>, &'static str> {
    if name == "-" {
        return bounded_read(io::stdin().lock());
    }
    let path = Path::new(name);
    let declared = fs::symlink_metadata(path).map_err(|_| "provider_manifest_read")?;
    if !declared.is_file() {
        return Err("provider_manifest_read");
    }
    let input = open_manifest(path).map_err(|_| "provider_manifest_read")?;
    if !input
        .metadata()
        .map_err(|_| "provider_manifest_read")?
        .is_file()
    {
        return Err("provider_manifest_read");
    }
    bounded_read(input)
}

#[cfg(target_os = "linux")]
fn open_manifest(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open};
    Ok(File::from(open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?))
}

#[cfg(not(target_os = "linux"))]
fn open_manifest(path: &Path) -> io::Result<File> {
    File::open(path)
}

#[cfg(target_os = "linux")]
fn evidence(manifest: &ProviderManifest) -> Result<String, &'static str> {
    use remote_protocol::Sha256Digest;
    use sha2::{Digest, Sha256};
    let transport = manifest.transport();
    provider_artifact::verify(transport.executable(), transport.executable_sha256())
        .map_err(|_| "provider_artifact_unverified")?;
    let bytes = manifest.canonical_json().map_err(|error| error.code())?;
    Ok(Sha256Digest::from_bytes(Sha256::digest(bytes).into()).to_string())
}

#[cfg(not(target_os = "linux"))]
fn evidence(_: &ProviderManifest) -> Result<String, &'static str> {
    // The v1 lexical path checks are portable. Other platforms need a
    // separately verified owner/ACL and executable identity boundary.
    Err("provider_artifact_platform")
}

fn validate(options: &Options) -> Result<Value, &'static str> {
    let raw = read_manifest(&options.manifest)?;
    let manifest = ProviderManifest::decode(&raw).map_err(|error| error.code())?;
    let digest = evidence(&manifest)?;
    let read = manifest
        .tools()
        .iter()
        .filter(|tool| tool.required_scope() == ProviderScope::Read)
        .count();
    Ok(json!({
        "status": "validated",
        "source_id": manifest.source_id(),
        "manifest_sha256": digest,
        "tools": manifest.tools().len(),
        "read_tools": read,
        "execute_tools": manifest.tools().len() - read,
        "artifact_verified": true,
        "changed": false,
    }))
}

fn output(value: &Value, machine: bool, mut sink: impl Write) -> io::Result<()> {
    if machine {
        writeln!(sink, "{value}")
    } else {
        writeln!(
            sink,
            "Validated provider {} ({} tools).",
            value["source_id"].as_str().unwrap_or_default(),
            value["tools"]
        )
    }
}

fn run(args: Vec<OsString>, machine: bool) -> Result<(), &'static str> {
    if args.get(1).is_some_and(|arg| arg == "validate") {
        let options = options(args.into_iter())?;
        let report = validate(&options)?;
        return output(&report, options.json, io::stdout().lock()).map_err(|_| "provider_output");
    }
    #[cfg(target_os = "linux")]
    {
        let report = provider_registry::run(args.into_iter())?;
        if machine {
            writeln!(io::stdout().lock(), "{report}").map_err(|_| "provider_output")
        } else if let Some(providers) = report["providers"].as_array() {
            let mut table = comfy_table::Table::new();
            table.load_preset(comfy_table::presets::ASCII_MARKDOWN);
            table.set_header(["Provider", "Generation", "Tools"]);
            for item in providers {
                table.add_row([
                    item["source_id"].as_str().unwrap_or_default().to_owned(),
                    item["generation"].to_string(),
                    item["tools"].as_array().map_or(0, Vec::len).to_string(),
                ]);
            }
            writeln!(io::stdout().lock(), "{table}").map_err(|_| "provider_output")
        } else {
            writeln!(io::stdout().lock(), "Provider catalog {}", report["status"])
                .map_err(|_| "provider_output")
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = machine;
        Err("provider_catalog_platform")
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().collect();
    let machine = args.iter().any(|arg| arg == "--json" || arg == "-j");
    if args.len() == 1 {
        let _ = cli::Cli::command().print_help();
        println!();
        return ExitCode::SUCCESS;
    }
    let parsed = match cli::Cli::try_parse_from(&args) {
        Ok(parsed) => parsed,
        Err(error) if !error.use_stderr() => {
            let _ = error.print();
            return ExitCode::SUCCESS;
        }
        // Keep diagnostics bounded; clap's detailed parse errors can echo
        // untrusted inputs including paths and trace values.
        Err(_) => return refuse(machine, "provider_usage"),
    };
    let start = std::time::Instant::now();
    let (name, result) = match parsed.command {
        cli::Command::Provider { operation } => {
            let args = operation.legacy_args(parsed.json, parsed.no_mutate);
            let name = format!("provider {}", args[1].to_string_lossy());
            let result = run(args, parsed.json);
            (name, result)
        }
        cli::Command::Completions { shell } => {
            if parsed.json {
                return refuse(true, "completion_requires_text");
            }
            clap_complete::generate(
                shell,
                &mut cli::Cli::command(),
                "gway-remote",
                &mut io::stdout().lock(),
            );
            ("completions".to_owned(), Ok(()))
        }
    };
    if parsed.timed {
        eprintln!("{}: {} ms", name, start.elapsed().as_millis());
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => refuse(parsed.json, code),
    }
}

fn refuse(machine: bool, code: &str) -> ExitCode {
    if machine {
        eprintln!("{}", json!({"status":"refused","code":code}));
    } else {
        eprintln!("Operation refused ({code}). See --help for supported arguments.");
    }
    ExitCode::FAILURE
}
