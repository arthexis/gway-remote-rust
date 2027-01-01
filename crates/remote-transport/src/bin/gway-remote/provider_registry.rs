//! Local installer operations. Filesystem ownership and the ledger writer
//! lease are the existing authority boundary.
use super::{provider_artifact, read_manifest};
use remote_ledger::{
    CatalogChange, CatalogError, CatalogHead, CatalogUpgrade, CatalogUpgradeSource,
    WriterByteBudget, WriterContinuity, WriterSession, provider_catalog, provider_status,
};
use remote_protocol::{ProviderManifest, ProviderTraceContext, RequestId, Sha256Digest};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    num::{NonZeroU32, NonZeroU64},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

const IMAGE_LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Init,
    Upgrade,
    Register,
    Unregister,
    List,
    Status,
}

struct Options {
    operation: Operation,
    ledger: PathBuf,
    subject: Option<OsString>,
    expected: Option<i64>,
    no_mutate: bool,
    upgrade: Option<UpgradeOptions>,
}

struct UpgradeOptions {
    backup: PathBuf,
    source: CatalogUpgradeSource,
    baseline: WriterContinuity,
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Options, &'static str> {
    if args.next().is_none_or(|a| a != "provider") {
        return Err("provider_usage");
    }
    let operation = match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
        Some("init") => Operation::Init,
        Some("upgrade") => Operation::Upgrade,
        Some("register") => Operation::Register,
        Some("unregister") => Operation::Unregister,
        Some("list") => Operation::List,
        Some("status") => Operation::Status,
        _ => return Err("provider_usage"),
    };
    let (mut ledger, mut subject, mut expected) = (None, None, None);
    let (mut backup, mut schema, mut ledger_id, mut digest) = (None, None, None, None);
    let (mut json, mut no_mutate, mut trace) = (false, false, false);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--ledger") if ledger.is_none() => ledger = args.next().map(PathBuf::from),
            Some("--backup") if operation == Operation::Upgrade && backup.is_none() => {
                backup = args.next().map(PathBuf::from);
            }
            Some("--source-schema") if operation == Operation::Upgrade && schema.is_none() => {
                schema = Some(
                    args.next()
                        .and_then(|value| value.to_str()?.parse().ok())
                        .and_then(CatalogUpgradeSource::from_schema)
                        .ok_or("provider_usage")?,
                );
            }
            Some("--ledger-id") if operation == Operation::Upgrade && ledger_id.is_none() => {
                ledger_id = Some(
                    args.next()
                        .and_then(|value| value.to_str()?.parse::<RequestId>().ok())
                        .ok_or("provider_usage")?,
                );
            }
            Some("--backup-sha256") if operation == Operation::Upgrade && digest.is_none() => {
                digest = Some(
                    args.next()
                        .and_then(|value| value.to_str()?.parse::<Sha256Digest>().ok())
                        .ok_or("provider_usage")?,
                );
            }
            Some("--manifest") if operation == Operation::Register && subject.is_none() => {
                subject = Some(args.next().ok_or("provider_usage")?);
            }
            Some("--if-generation") if expected.is_none() => {
                expected = Some(
                    args.next()
                        .and_then(|arg| arg.to_str()?.parse::<i64>().ok())
                        .filter(|generation| *generation >= 0)
                        .ok_or("provider_usage")?,
                );
            }
            Some("-j" | "--json") if !json => json = true,
            Some("-M" | "--no-mutate") if !no_mutate => no_mutate = true,
            Some("--traceparent") if !trace => {
                let value = args.next().ok_or("provider_usage")?;
                ProviderTraceContext::parse(value.to_str().ok_or("provider_trace_context")?)
                    .map_err(|error| error.code())?;
                trace = true;
            }
            Some(flag) if flag != "-" && flag.starts_with('-') => return Err("provider_usage"),
            _ if subject.is_none() => subject = Some(arg),
            _ => return Err("provider_usage"),
        }
    }
    if matches!(
        operation,
        Operation::Register | Operation::Unregister | Operation::Status
    ) != subject.is_some()
        || matches!(operation, Operation::Register | Operation::Unregister) != expected.is_some()
    {
        return Err("provider_usage");
    }
    let ledger = ledger
        .filter(|path| path.is_absolute())
        .ok_or("provider_usage")?;
    let upgrade = if operation == Operation::Upgrade {
        Some(UpgradeOptions {
            backup: backup
                .filter(|path| path.is_absolute())
                .ok_or("provider_usage")?,
            source: schema.ok_or("provider_usage")?,
            baseline: WriterContinuity {
                ledger_id: ledger_id.ok_or("provider_usage")?,
                image_sha256: digest.ok_or("provider_usage")?,
            },
        })
    } else {
        None
    };
    Ok(Options {
        operation,
        ledger,
        subject,
        expected,
        no_mutate,
        upgrade,
    })
}

fn clock() -> Result<i64, &'static str> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "provider_clock")?;
    i64::try_from(now.as_micros()).map_err(|_| "provider_clock")
}

fn head(status: &str, name: &str, head: CatalogHead, changed: bool) -> Value {
    json!({
        "status": status,
        "source_id": name,
        "generation": head.generation,
        "manifest_sha256": head.manifest_sha256,
        "active": head.manifest_sha256.is_some(),
        "changed": changed,
    })
}

fn change(status: &str, name: &str, change: CatalogChange) -> Value {
    head(status, name, change.head, change.changed)
}

pub(super) fn run(args: impl Iterator<Item = OsString>) -> Result<Value, &'static str> {
    let options = parse(args)?;
    let limit = NonZeroU64::new(IMAGE_LIMIT).unwrap();
    let budget = WriterByteBudget {
        admission_bytes: 16 * 1024 * 1024,
        database_bytes: IMAGE_LIMIT,
        spare_bytes: NonZeroU64::new(64 * 1024 * 1024).unwrap(),
    };
    let capacity = NonZeroU32::new(4096).unwrap();
    let open = || {
        WriterSession::open_bounded(&options.ledger, capacity, budget).map_err(|error| error.code())
    };
    let subject = || {
        options
            .subject
            .as_deref()
            .and_then(std::ffi::OsStr::to_str)
            .filter(|name| ProviderManifest::valid_source_id(name))
            .ok_or("provider_source_id")
    };
    if options.no_mutate
        && matches!(
            options.operation,
            Operation::Init | Operation::Upgrade | Operation::Register | Operation::Unregister
        )
    {
        return Err("provider_mutation_disabled");
    }
    match options.operation {
        Operation::Init => {
            WriterSession::create_catalog(&options.ledger, capacity, budget)
                .map_err(|e| e.code())?;
            Ok(json!({"status": "initialized", "changed": true}))
        }
        Operation::Upgrade => {
            let options_upgrade = options.upgrade.ok_or("provider_usage")?;
            let changed = WriterSession::upgrade_catalog(
                &options.ledger,
                capacity,
                budget,
                CatalogUpgrade {
                    source: options_upgrade.source,
                    backup: &options_upgrade.backup,
                    baseline: options_upgrade.baseline,
                },
            )
            .map_err(CatalogError::code)?;
            Ok(json!({
                "status":"catalog_current",
                "schema":options_upgrade.source.target_schema(),
                "changed":changed,
            }))
        }
        Operation::Register => {
            let raw = read_manifest(options.subject.as_ref().ok_or("provider_usage")?)?;
            let manifest = ProviderManifest::decode(&raw).map_err(|e| e.code())?;
            let transport = manifest.transport();
            let event = open()?
                .register_provider(
                    &manifest,
                    options.expected.ok_or("provider_usage")?,
                    clock()?,
                    || {
                        provider_artifact::verify(
                            transport.executable(),
                            transport.executable_sha256(),
                        )
                        .map_err(|_| CatalogError::Evidence)
                    },
                )
                .map_err(CatalogError::code)?;
            Ok(change("registered", manifest.source_id(), event))
        }
        Operation::Unregister => {
            let source = subject()?;
            let event = open()?
                .withdraw_provider(source, options.expected.ok_or("provider_usage")?, clock()?)
                .map_err(CatalogError::code)?;
            Ok(change("withdrawn", source, event))
        }
        Operation::List => {
            let catalog = provider_catalog(&options.ledger, limit).map_err(CatalogError::code)?;
            Ok(json!({"status":"listed", "providers":catalog, "changed":false}))
        }
        Operation::Status => {
            let source = subject()?;
            let item =
                provider_status(&options.ledger, limit, source).map_err(CatalogError::code)?;
            Ok(head("status", source, item, false))
        }
    }
}
