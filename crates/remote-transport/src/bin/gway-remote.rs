//! Local provider validation. No provider process or database is opened.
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

const HELP: &str = "gway-remote provider validate <manifest|-> [-j|--json] [-M|--no-mutate]\ngway-remote provider validate --manifest <manifest|-> [--traceparent <context>]";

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

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.is_empty()
        || args == ["--help"]
        || args == ["provider", "--help"]
        || args == ["provider", "validate", "--help"]
    {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let machine = args.iter().any(|arg| arg == "--json" || arg == "-j");
    let result = options(args.into_iter()).and_then(|options| {
        let report = validate(&options)?;
        output(&report, options.json, io::stdout().lock()).map_err(|_| "provider_output")
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => {
            if machine {
                eprintln!("{}", json!({"status":"refused","code":code}));
            } else {
                eprintln!("Provider validation refused ({code}).");
            }
            ExitCode::FAILURE
        }
    }
}
