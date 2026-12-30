use remote_ledger::demand_audit::legacy_snapshot_report;
#[cfg(target_os = "linux")]
use remote_ledger::demand_audit::runner::{run_approved_offline_job, run_offline_job};
use std::{env, path::Path, process::ExitCode};
use time::{Date, format_description};

fn utc_date(value: &std::ffi::OsStr) -> Option<Date> {
    let format = format_description::parse_borrowed::<2>("[year]-[month]-[day]").ok()?;
    Date::parse(value.to_str()?, &format).ok()
}

fn run() -> Option<()> {
    let mut args = env::args_os().skip(1);
    let first = args.next()?;
    #[cfg(target_os = "linux")]
    if first == "--approved-job" {
        let grant = args.next()?;
        if args.next().is_some() {
            return None;
        }
        return run_approved_offline_job(Path::new(&grant)).ok();
    }
    #[cfg(target_os = "linux")]
    if first == "--custody" {
        let (manifest, snapshot, output, start, end) = (
            args.next()?,
            args.next()?,
            args.next()?,
            args.next()?,
            args.next()?,
        );
        if args.next().is_some() {
            return None;
        }
        return run_offline_job(
            Path::new(&manifest),
            Path::new(&snapshot),
            Path::new(&output),
            utc_date(&start)?,
            utc_date(&end)?,
        )
        .ok();
    }
    let (start, end) = (args.next()?, args.next()?);
    if args.next().is_some() {
        return None;
    }
    let aggregate =
        legacy_snapshot_report(Path::new(&first), utc_date(&start)?, utc_date(&end)?).ok()?;
    println!("{aggregate}");
    Some(())
}

fn main() -> ExitCode {
    if run().is_some() {
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "Usage: gway-node-exec-demand-audit ABSOLUTE_PRIVATE_SNAPSHOT START_UTC END_UTC_EXCLUSIVE"
        );
        #[cfg(target_os = "linux")]
        eprintln!(
            "   or: gway-node-exec-demand-audit --custody MANIFEST SNAPSHOT PRIVATE_OUTPUT_DIR START_UTC END_UTC_EXCLUSIVE"
        );
        #[cfg(target_os = "linux")]
        eprintln!("   or: gway-node-exec-demand-audit --approved-job ABSOLUTE_CUSTODY_GRANT");
        eprintln!("Audit unavailable; no aggregate emitted to stdout.");
        ExitCode::FAILURE
    }
}
