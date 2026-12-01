use safetensors_auditor::{inspect, Limits};
use std::{env, fs::File, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().collect();
    if args.len() != 2 {
        eprintln!("usage: safetensors-auditor FILE");
        return ExitCode::from(2);
    }
    let result = File::open(&args[1])
        .map_err(safetensors_auditor::AuditError::from)
        .and_then(|f| inspect(f, &Limits::default()));
    match result {
        Ok(report) => {
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!(
                "{{\"diagnostics\":[{}]}}",
                serde_json::to_string(&error.0).unwrap()
            );
            ExitCode::FAILURE
        }
    }
}
