use ebpf_policy_auditor::{audit, Policy};
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::process::ExitCode;

fn run() -> Result<ExitCode, String> {
    let mut args = env::args().skip(1);
    let Some(input) = args.next() else {
        return Err("usage: ebpf-policy-auditor <object.o> [--policy policy.json]".into());
    };
    let mut policy_path = None;
    while let Some(arg) = args.next() {
        if arg == "--policy" {
            policy_path = Some(
                args.next()
                    .ok_or_else(|| "--policy requires a path".to_string())?,
            );
        } else {
            return Err(format!("unknown argument {arg}"));
        }
    }
    let data = fs::read(&input).map_err(|e| format!("cannot read input: {e}"))?;
    let policy = if let Some(path) = policy_path {
        let value: Value = serde_json::from_slice(
            &fs::read(path).map_err(|e| format!("cannot read policy: {e}"))?,
        )
        .map_err(|e| format!("invalid policy JSON: {e}"))?;
        Policy::from_json(&value).map_err(|e| e.to_string())?
    } else {
        Policy::default()
    };
    let report = audit(&data, &policy).map_err(|e| e.to_string())?;
    let violated = !report["clean"].as_bool().unwrap_or(false);
    println!(
        "{}",
        serde_json::to_string(&report).map_err(|e| e.to_string())?
    );
    Ok(if violated {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            println!("{}", json!({"schema_version":1,"error":error}));
            ExitCode::from(2)
        }
    }
}
