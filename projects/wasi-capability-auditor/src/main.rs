use clap::Parser;
use serde_json::Value;
use std::{path::PathBuf, process::ExitCode};
use wasi_capability_auditor::{audit_path, Limits, Policy};

#[derive(Parser)]
#[command(about = "Audit WebAssembly core module imports for WASI capability requirements")]
struct Args {
    module: PathBuf,
    #[arg(long)] policy: Option<PathBuf>,
    #[arg(long, default_value_t = 16 * 1024 * 1024)] max_bytes: usize,
    #[arg(long, default_value_t = 100_000)] max_imports: usize,
    #[arg(long, default_value_t = 4096)] max_name_bytes: usize,
}
fn run() -> Result<ExitCode, String> {
    let args = Args::try_parse().map_err(|e| e.to_string())?;
    let policy = if let Some(path) = args.policy {
        let data = std::fs::read(path).map_err(|e| format!("cannot read policy: {e}"))?;
        let value: Value = serde_json::from_slice(&data).map_err(|e| format!("invalid policy JSON: {e}"))?;
        serde_json::from_value::<Policy>(value).map_err(|e| format!("invalid policy: {e}"))?
    } else { Policy::default() };
    let limits = Limits { input_bytes: args.max_bytes, imports: args.max_imports, name_bytes: args.max_name_bytes };
    let report = audit_path(&args.module, &limits, &policy).map_err(|e| e.to_string())?;
    let rejected = !report.findings.is_empty();
    println!("{}", serde_json::to_string(&report).map_err(|e| e.to_string())?);
    Ok(if rejected { ExitCode::from(1) } else { ExitCode::SUCCESS })
}
fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => { println!("{}", serde_json::json!({"schema_version":1,"error":error})); ExitCode::from(2) }
    }
}
