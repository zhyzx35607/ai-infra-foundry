use clap::Parser as ClapParser;
use std::{fs, path::PathBuf, process::ExitCode};
use wasm_component_auditor::{audit_path, check_compatibility, AuditError, Limits, Policy};

#[derive(ClapParser)]
#[command(about = "Inventory and policy-check a WebAssembly component")]
struct Args {
    /// In compatibility mode, paths are audited together and imports are linked across them.
    #[arg(long, conflicts_with = "policy")]
    compatibility: bool,
    input: PathBuf,
    /// Additional component paths for --compatibility mode.
    #[arg(long = "component", requires = "compatibility")]
    components: Vec<PathBuf>,
    #[arg(long)]
    policy: Option<PathBuf>,
    #[arg(long, default_value_t = 16 * 1024 * 1024)]
    max_bytes: usize,
    #[arg(long, default_value_t = 32)]
    max_depth: usize,
    #[arg(long, default_value_t = 4096)]
    max_name_bytes: usize,
    #[arg(long, default_value_t = 4096)]
    max_interfaces: usize,
}
fn main() -> ExitCode {
    let args = Args::parse();
    if args.compatibility {
        let limits = Limits {
            input_bytes: args.max_bytes,
            nesting_depth: args.max_depth,
            decoded_name_bytes: args.max_name_bytes,
            interfaces: args.max_interfaces,
        };
        let mut components = Vec::new();
        for path in std::iter::once(args.input).chain(args.components) {
            match audit_path(&path, &limits, &Policy::default()) {
                Ok(inventory) => components.push((path.display().to_string(), inventory)),
                Err(error) => {
                    let out = serde_json::json!({"error":{"code": error_code(&error), "message": error.to_string()}});
                    println!("{}", out);
                    return ExitCode::from(2);
                }
            }
        }
        let report = check_compatibility(&components);
        let exit = if report.unresolved_links.is_empty() {
            0
        } else {
            4
        };
        println!(
            "{}",
            serde_json::to_string(&report).expect("serializing report cannot fail")
        );
        return ExitCode::from(exit);
    }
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
        interfaces: args.max_interfaces,
    };
    let result = audit_path(&args.input, &limits, &policy);
    match result {
        Ok(inventory) => {
            let exit = finding_exit(&inventory.policy_violations);
            println!(
                "{}",
                serde_json::to_string(&inventory).expect("serializing inventory cannot fail")
            );
            ExitCode::from(exit)
        }
        Err(error) => {
            let out = serde_json::json!({"error":{"code": error_code(&error), "message": error.to_string()}});
            println!("{}", out);
            ExitCode::from(2)
        }
    }
}
fn finding_exit(findings: &[wasm_component_auditor::Diagnostic]) -> u8 {
    if findings
        .iter()
        .any(|finding| finding.code == "unresolved_link")
    {
        4
    } else if findings.iter().any(|finding| {
        matches!(
            finding.code.as_str(),
            "forbidden_import" | "import_not_allowed" | "forbidden_interface"
        )
    }) {
        3
    } else if findings.is_empty() {
        0
    } else {
        1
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
