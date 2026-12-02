use grpc_contract_auditor::{decode_and_compare, Policy, Severity};
use std::{env, fs, process::ExitCode};

fn run() -> Result<bool, String> {
    let mut args = env::args().skip(1);
    let baseline = args.next().ok_or_else(|| "usage: grpc-contract-auditor BASELINE CANDIDATE [--breaking error|warning|info] [--behavioral error|warning|info]".to_owned())?;
    let candidate = args
        .next()
        .ok_or_else(|| "candidate descriptor path is required".to_owned())?;
    let mut policy = Policy::default();
    while let Some(arg) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("{arg} requires error, warning, or info"))?;
        let severity = match value.as_str() {
            "error" => Severity::Error,
            "warning" => Severity::Warning,
            "info" => Severity::Info,
            _ => return Err(format!("{arg} requires error, warning, or info")),
        };
        match arg.as_str() {
            "--breaking" => policy.breaking = severity,
            "--behavioral" => policy.behavioral = severity,
            _ => return Err(format!("unknown option '{arg}'")),
        }
    }
    let baseline_bytes = fs::read(&baseline).map_err(|error| format!("{baseline}: {error}"))?;
    let candidate_bytes = fs::read(&candidate).map_err(|error| format!("{candidate}: {error}"))?;
    let report = decode_and_compare(&baseline_bytes, &candidate_bytes, policy)?;
    let json = serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?;
    println!("{json}");
    Ok(report.compatible)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("grpc-contract-auditor: {error}");
            ExitCode::from(2)
        }
    }
}
