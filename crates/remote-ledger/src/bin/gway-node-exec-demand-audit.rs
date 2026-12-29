use remote_ledger::demand_audit::legacy_snapshot_report;
use std::{env, path::Path, process::ExitCode};
use time::{Date, format_description};

fn run() -> Option<serde_json::Value> {
    let mut args = env::args_os().skip(1);
    let (snapshot, start, end) = (args.next()?, args.next()?, args.next()?);
    if args.next().is_some() {
        return None;
    }
    let format = format_description::parse_borrowed::<2>("[year]-[month]-[day]").ok()?;
    let start = Date::parse(start.to_str()?, &format).ok()?;
    let end = Date::parse(end.to_str()?, &format).ok()?;
    legacy_snapshot_report(Path::new(&snapshot), start, end).ok()
}

fn main() -> ExitCode {
    match run() {
        Some(aggregate) => {
            println!("{aggregate}");
            ExitCode::SUCCESS
        }
        None => {
            eprintln!(
                "Usage: gway-node-exec-demand-audit ABSOLUTE_PRIVATE_SNAPSHOT START_UTC END_UTC_EXCLUSIVE"
            );
            eprintln!("Audit unavailable; no aggregate emitted.");
            ExitCode::FAILURE
        }
    }
}
