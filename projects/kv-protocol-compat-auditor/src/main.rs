use kv_protocol_compat_auditor::{compare, parse, Finding, Report};
use std::{env, fs, process};

fn main() {
    match run() {
        Ok(code) => process::exit(code),
        Err(error) => {
            eprintln!("kv-protocol-compat-auditor: {error}");
            process::exit(2);
        }
    }
}
fn run() -> Result<i32, String> {
    let mut args = env::args().skip(1);
    let mut threshold = "breaking".to_string();
    let mut positional = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fail-on" => {
                threshold = args
                    .next()
                    .ok_or("--fail-on requires warning or breaking")?;
            }
            "-h" | "--help" => {
                println!("Usage: kv-protocol-compat-auditor [--fail-on warning|breaking] BASELINE.json CANDIDATE.json");
                return Ok(0);
            }
            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}")),
            _ => positional.push(arg),
        }
    }
    if positional.len() != 2 {
        return Err("expected baseline and candidate schema paths".into());
    }
    if threshold != "warning" && threshold != "breaking" {
        return Err("--fail-on must be warning or breaking".into());
    }
    let baseline =
        parse(&fs::read(&positional[0]).map_err(|e| format!("{}: {e}", positional[0]))?)?;
    let candidate =
        parse(&fs::read(&positional[1]).map_err(|e| format!("{}: {e}", positional[1]))?)?;
    let report = compare(&baseline, &candidate);
    println!(
        "{}",
        serde_json::to_string(&report).map_err(|e| e.to_string())?
    );
    Ok(if fails(&report, &threshold) { 1 } else { 0 })
}
fn fails(report: &Report, threshold: &str) -> bool {
    report.findings.iter().any(|f: &Finding| {
        f.severity == kv_protocol_compat_auditor::Severity::Breaking
            || (threshold == "warning"
                && f.severity == kv_protocol_compat_auditor::Severity::Warning)
    })
}
