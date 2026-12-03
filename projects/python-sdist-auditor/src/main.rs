use clap::Parser;
use python_sdist_auditor::{audit, parse_manifest};
use std::{fs, process};

#[derive(Parser)]
#[command(about = "Offline Python source distribution reproducibility auditor")]
struct Args {
    #[arg(long)]
    archive: String,
    #[arg(long)]
    manifest: String,
    #[arg(long, default_value_t = false)]
    fail_on_drift: bool,
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    fail_on_unsafe: bool,
}
fn run() -> Result<(), String> {
    let args = Args::parse();
    let mb = fs::read(&args.manifest).map_err(|e| format!("read manifest: {e}"))?;
    let manifest = parse_manifest(&mb)?;
    let ab = fs::read(&args.archive).map_err(|e| format!("read archive: {e}"))?;
    let report = audit(&ab, &args.archive, &manifest);
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    if args.fail_on_unsafe && report.has_unsafe() {
        return Err("archive contains unsafe or invalid data".into());
    }
    if args.fail_on_drift && report.has_drift() {
        return Err("archive differs from manifest".into());
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(1);
    }
}
