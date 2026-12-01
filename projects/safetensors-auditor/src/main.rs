use safetensors_auditor::{inspect, Limits};
use std::{env, fs::File, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().collect();
    let checksum = args.get(1).is_some_and(|a| a == "--checksum");
    let file_arg = args.get(if checksum { 2 } else { 1 });
    if args.len() != if checksum { 3 } else { 2 } {
        eprintln!("usage: safetensors-auditor [--checksum] FILE");
        return ExitCode::from(2);
    }
    let limits = Limits {
        checksums: checksum,
        ..Limits::default()
    };
    let result = File::open(file_arg.expect("argument count checked"))
        .map_err(safetensors_auditor::AuditError::from)
        .and_then(|f| inspect(f, &limits));
    match result {
        Ok(report) => {
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!("{}", serde_json::json!({"diagnostics": [error.0]}));
            ExitCode::FAILURE
        }
    }
}
