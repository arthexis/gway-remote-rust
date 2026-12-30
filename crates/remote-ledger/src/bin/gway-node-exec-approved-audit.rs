use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn run() -> Option<()> {
    use remote_ledger::demand_audit::runner::run_approved_offline_job;
    use std::{env, path::Path};

    let mut args = env::args_os().skip(1);
    (args.next()? == "--approved-job").then_some(())?;
    let grant = args.next()?;
    if args.next().is_some() {
        return None;
    }
    run_approved_offline_job(Path::new(&grant)).ok()
}

#[cfg(not(target_os = "linux"))]
fn run() -> Option<()> {
    None
}

fn main() -> ExitCode {
    if run().is_some() {
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "Approved audit unavailable. Usage: gway-node-exec-approved-audit --approved-job ABSOLUTE_CUSTODY_GRANT"
        );
        ExitCode::FAILURE
    }
}
