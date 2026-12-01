use std::{path::PathBuf, process::ExitCode};
use tls_cert_auditor::audit;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let mut chain = None; let mut roots = None; let mut hostname = None; let mut at = None; let mut minimum = "info".to_string();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--chain") => chain = args.next().map(PathBuf::from),
            Some("--roots") => roots = args.next().map(PathBuf::from),
            Some("--hostname") => hostname = args.next().and_then(|s| s.into_string().ok()),
            Some("--at") => at = args.next().and_then(|s| s.into_string().ok()),
            Some("--severity") => minimum = args.next().and_then(|s| s.into_string().ok()).unwrap_or_default(),
            _ => { usage(); return ExitCode::from(2); }
        }
    }
    let (Some(chain), Some(roots)) = (chain, roots) else { usage(); return ExitCode::from(2); };
    if !["info", "warning", "error"].contains(&minimum.as_str()) { usage(); return ExitCode::from(2); }
    match audit(&chain, &roots, hostname.as_deref(), at.as_deref()) {
        Ok(mut report) => {
            report.findings.retain(|f| match minimum.as_str() { "error" => f.severity == "error", "warning" => f.severity != "info", _ => true });
            println!("{}", serde_json::to_string_pretty(&report).expect("serialize report"));
            match report.result.as_str() { "valid" | "policy_warning" => ExitCode::SUCCESS, "invalid" => ExitCode::from(1), _ => ExitCode::from(3) }
        }
        Err(e) => { eprintln!("tls-cert-auditor: {e}"); ExitCode::from(2) }
    }
}

fn usage() { eprintln!("usage: tls-cert-auditor --chain FILE --roots FILE [--hostname NAME] [--at UNIX_TIME] [--severity info|warning|error]"); }
