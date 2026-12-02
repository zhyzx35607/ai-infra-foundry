use std::{env, fs, process::ExitCode};

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let Some(path) = args.next() else { eprintln!("usage: tensor-stride-auditor <manifest.json>"); return ExitCode::from(2); };
    if args.next().is_some() { eprintln!("usage: tensor-stride-auditor <manifest.json>"); return ExitCode::from(2); }
    let result = fs::read(path).map_err(|e| e.to_string()).and_then(|bytes| tensor_stride_auditor::analyze_json(&bytes));
    match result {
        Ok(report) => { println!("{}", serde_json::to_string_pretty(&report).expect("report serializes")); if report.valid { ExitCode::SUCCESS } else { ExitCode::from(1) } }
        Err(error) => { println!("{{\"valid\":false,\"error\":{}}}", serde_json::to_string(&error).expect("error serializes")); ExitCode::from(2) }
    }
}
