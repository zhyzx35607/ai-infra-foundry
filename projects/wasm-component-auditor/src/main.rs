use clap::Parser as ClapParser;
use std::{fs, path::PathBuf, process::ExitCode};
use wasm_component_auditor::{audit_path, AuditError, Limits, Policy};

#[derive(ClapParser)]
#[command(about = "Inventory and policy-check a WebAssembly component")]
struct Args {
    input: PathBuf,
    #[arg(long)]
    policy: Option<PathBuf>,
    #[arg(long, default_value_t = 16 * 1024 * 1024)]
    max_bytes: usize,
    #[arg(long, default_value_t = 32)]
    max_depth: usize,
    #[arg(long, default_value_t = 4096)]
    max_name_bytes: usize,
}
fn main() -> ExitCode {
    let args = Args::parse();
    let policy = match args.policy {
        Some(path) => match fs::read(path)
            .and_then(|b| serde_json::from_slice::<Policy>(&b).map_err(std::io::Error::other))
        {
            Ok(p) => p,
            Err(e) => {
                eprintln!("policy error: {e}");
                return ExitCode::from(2);
            }
        },
        None => Policy::default(),
    };
    let limits = Limits {
        input_bytes: args.max_bytes,
        nesting_depth: args.max_depth,
        decoded_name_bytes: args.max_name_bytes,
        ..Limits::default()
    };
    let result = audit_path(&args.input, &limits, &policy);
    match result {
        Ok(inventory) => {
            let failed = !inventory.policy_violations.is_empty();
            println!(
                "{}",
                serde_json::to_string(&inventory).expect("serializing inventory cannot fail")
            );
            if failed {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => {
            let out = serde_json::json!({"error":{"code": error_code(&error), "message": error.to_string()}});
            println!("{}", out);
            ExitCode::from(2)
        }
    }
}
fn error_code(error: &AuditError) -> &'static str {
    match error {
        AuditError::InputLimit => "input_limit",
        AuditError::NestingLimit => "nesting_limit",
        AuditError::NameLimit => "name_limit",
        AuditError::InterfaceLimit => "interface_limit",
        AuditError::Parse(_) => "invalid_component",
        AuditError::NotComponent => "not_component",
        AuditError::Io(_) => "io_error",
    }
}
