use protobuf_wire_compat_auditor::{compare, parse_descriptor_set, Severity};
use std::{env, fs, process};
fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 2 {
        return Err("usage: protobuf-wire-compat-auditor <baseline.pb> <candidate.pb> [--fail-on-breaking] [--pretty]".into());
    }
    let (mut fail, mut pretty) = (false, false);
    for a in &args[2..] {
        match a.as_str() {
            "--fail-on-breaking" => fail = true,
            "--pretty" => pretty = true,
            _ => return Err(format!("unknown option: {a}")),
        }
    }
    let old = fs::read(&args[0]).map_err(|e| format!("{}: {e}", args[0]))?;
    let new = fs::read(&args[1]).map_err(|e| format!("{}: {e}", args[1]))?;
    let report = compare(
        &parse_descriptor_set(&old).map_err(|e| e.to_string())?,
        &parse_descriptor_set(&new).map_err(|e| e.to_string())?,
    );
    let json = if pretty {
        serde_json::to_string_pretty(&report)
    } else {
        serde_json::to_string(&report)
    }
    .map_err(|e| e.to_string())?;
    println!("{json}");
    if fail && report.iter().any(|f| f.severity == Severity::Breaking) {
        process::exit(2)
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(1)
    }
}
