use oci_signature_policy_engine::{evaluate, parse_bundle, Policy};
use std::{env, fs, process::ExitCode};

fn run() -> Result<bool, String> {
    let mut bundle_path = None;
    let mut policy_path = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("Usage: oci-signature-policy --bundle BUNDLE.json --policy POLICY.json");
            return Ok(true);
        }
        let value = args.next().ok_or_else(|| format!("missing value for {arg}"))?;
        match arg.as_str() {
            "--bundle" => bundle_path = Some(value),
            "--policy" => policy_path = Some(value),
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    let bundle_path = bundle_path.ok_or("missing --bundle")?;
    let policy_path = policy_path.ok_or("missing --policy")?;
    let bundle_bytes = fs::read(&bundle_path).map_err(|e| format!("read bundle {bundle_path}: {e}"))?;
    let bundle = parse_bundle(&bundle_bytes).map_err(|e| format!("parse bundle: {e}"))?;
    let policy_bytes = fs::read(&policy_path).map_err(|e| format!("read policy {policy_path}: {e}"))?;
    let policy: Policy = serde_json::from_slice(&policy_bytes).map_err(|e| format!("parse policy: {e}"))?;
    let result = evaluate(&bundle, &policy);
    let accepted = result.accepted;
    println!("{}", serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?);
    Ok(accepted)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("oci-policy: {error}");
            ExitCode::from(2)
        }
    }
}
