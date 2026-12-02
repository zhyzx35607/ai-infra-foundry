use clap::Parser;
use std::{path::PathBuf, process::ExitCode};
use wasm_sandbox_policy_auditor::{audit_path, read_policy, Limits};
#[derive(Parser)]
#[command(about = "Audit a WebAssembly module against sandbox capability and resource policy")]
struct Args {
    module: PathBuf,
    #[arg(long)]
    policy: PathBuf,
    #[arg(long, default_value_t = 32 * 1024 * 1024)]
    max_bytes: usize,
    #[arg(long, default_value_t = 100_000)]
    max_entries: usize,
    #[arg(long, default_value_t = 4096)]
    max_name_bytes: usize,
}
fn main() -> ExitCode {
    let args = Args::parse();
    let result = read_policy(&args.policy, 1_048_576).and_then(|p| {
        audit_path(
            &args.module,
            &Limits {
                input_bytes: args.max_bytes,
                entries: args.max_entries,
                name_bytes: args.max_name_bytes,
            },
            &p,
        )
    });
    match result {
        Ok(r) => {
            let rejected = !r.findings.is_empty();
            println!("{}", serde_json::to_string(&r).expect("report serializes"));
            if rejected {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            println!(
                "{}",
                serde_json::json!({"schema_version":1,"error":e.to_string()})
            );
            ExitCode::from(2)
        }
    }
}
