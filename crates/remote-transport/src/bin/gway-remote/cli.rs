//! Declarative human CLI. The existing provider handlers retain the
//! artifact, ownership, ledger, and effect checks; no new operations run here.
use clap::{Args, Parser, Subcommand};
use clap_complete::Shell;
use std::{ffi::OsString, path::PathBuf};

#[derive(Parser)]
#[command(name = "gway-remote", version, about = "Local GWay Remote operations")]
pub(super) struct Cli {
    /// Emit machine-readable JSON.
    #[arg(short, long, global = true)]
    pub json: bool,
    /// Report elapsed operation time on stderr.
    #[arg(short, long, global = true)]
    pub timed: bool,
    /// Refuse operations that change state.
    #[arg(short = 'M', long, global = true)]
    pub no_mutate: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub(super) enum Command {
    /// Validate manifests and administer the local provider catalog.
    Provider {
        #[command(subcommand)]
        operation: ProviderOperation,
    },
    /// Print shell completions to stdout (does not install them).
    Completions { shell: Shell },
}

#[derive(Args)]
pub(super) struct Manifest {
    #[arg(
        value_name = "MANIFEST",
        required_unless_present = "named",
        conflicts_with = "named"
    )]
    positional: Option<OsString>,
    #[arg(
        long = "manifest",
        value_name = "MANIFEST",
        conflicts_with = "positional"
    )]
    named: Option<OsString>,
}

impl Manifest {
    fn value(self) -> OsString {
        self.positional.or(self.named).expect("clap manifest group")
    }
}

#[derive(Args)]
pub(super) struct Catalog {
    /// Absolute path to the existing local ledger.
    #[arg(long)]
    ledger: PathBuf,
}

#[derive(Args)]
pub(super) struct Trace {
    #[arg(long, hide = true)]
    traceparent: Option<OsString>,
}

#[derive(Subcommand)]
pub(super) enum ProviderOperation {
    /// Validate the manifest and installed artifact without executing it.
    Validate {
        #[command(flatten)]
        manifest: Manifest,
        #[command(flatten)]
        trace: Trace,
    },
    /// Initialize a local catalog.
    Init {
        #[command(flatten)]
        catalog: Catalog,
        #[command(flatten)]
        trace: Trace,
    },
    /// List local provider metadata without invoking providers.
    List {
        #[command(flatten)]
        catalog: Catalog,
        #[command(flatten)]
        trace: Trace,
    },
    /// Read one local provider's status.
    Status {
        source: OsString,
        #[command(flatten)]
        catalog: Catalog,
        #[command(flatten)]
        trace: Trace,
    },
    /// Register a verified manifest at the expected catalog generation.
    Register {
        #[command(flatten)]
        manifest: Manifest,
        #[command(flatten)]
        catalog: Catalog,
        #[arg(long, value_parser = clap::value_parser!(i64).range(0..))]
        if_generation: i64,
        #[command(flatten)]
        trace: Trace,
    },
    /// Withdraw a provider at the expected catalog generation.
    Unregister {
        source: OsString,
        #[command(flatten)]
        catalog: Catalog,
        #[arg(long, value_parser = clap::value_parser!(i64).range(0..))]
        if_generation: i64,
        #[command(flatten)]
        trace: Trace,
    },
    /// Upgrade a local catalog using a verified backup.
    Upgrade {
        #[command(flatten)]
        catalog: Catalog,
        #[arg(long)]
        backup: PathBuf,
        #[arg(long, value_parser = ["10", "11", "13"])]
        source_schema: String,
        #[arg(long)]
        ledger_id: OsString,
        #[arg(long)]
        backup_sha256: OsString,
        #[command(flatten)]
        trace: Trace,
    },
}

impl ProviderOperation {
    // Transitional compatibility projection; domain validation and execution
    // stay in the existing handlers until the typed dispatcher is migrated.
    pub(super) fn legacy_args(self, json: bool, no_mutate: bool) -> Vec<OsString> {
        let mut args = vec!["provider".into()];
        let (name, catalog, trace, operands): (&str, Option<Catalog>, Trace, Vec<OsString>) =
            match self {
                Self::Validate { manifest, trace } => (
                    "validate",
                    None,
                    trace,
                    vec!["--manifest".into(), manifest.value()],
                ),
                Self::Init { catalog, trace } => ("init", Some(catalog), trace, vec![]),
                Self::List { catalog, trace } => ("list", Some(catalog), trace, vec![]),
                Self::Status {
                    source,
                    catalog,
                    trace,
                } => ("status", Some(catalog), trace, vec![source]),
                Self::Register {
                    manifest,
                    catalog,
                    if_generation,
                    trace,
                } => (
                    "register",
                    Some(catalog),
                    trace,
                    vec![
                        "--manifest".into(),
                        manifest.value(),
                        "--if-generation".into(),
                        if_generation.to_string().into(),
                    ],
                ),
                Self::Unregister {
                    source,
                    catalog,
                    if_generation,
                    trace,
                } => (
                    "unregister",
                    Some(catalog),
                    trace,
                    vec![
                        source,
                        "--if-generation".into(),
                        if_generation.to_string().into(),
                    ],
                ),
                Self::Upgrade {
                    catalog,
                    backup,
                    source_schema,
                    ledger_id,
                    backup_sha256,
                    trace,
                } => (
                    "upgrade",
                    Some(catalog),
                    trace,
                    vec![
                        "--backup".into(),
                        backup.into_os_string(),
                        "--source-schema".into(),
                        source_schema.into(),
                        "--ledger-id".into(),
                        ledger_id,
                        "--backup-sha256".into(),
                        backup_sha256,
                    ],
                ),
            };
        args.push(name.into());
        if let Some(catalog) = catalog {
            args.extend(["--ledger".into(), catalog.ledger.into_os_string()]);
        }
        args.extend(operands);
        if let Some(trace) = trace.traceparent {
            args.extend(["--traceparent".into(), trace]);
        }
        if json {
            args.push("--json".into());
        }
        if no_mutate {
            args.push("--no-mutate".into());
        }
        args
    }
}
