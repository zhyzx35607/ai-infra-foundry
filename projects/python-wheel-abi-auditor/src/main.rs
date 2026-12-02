use clap::Parser;
use python_wheel_abi_auditor::{audit_path, evaluate_targets, plan_compatibility, Limits, Target};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(about = "Bounded offline Python wheel safety auditor")]
struct Args {
    wheel: String,
    #[arg(long, default_value_t = 1000)]
    max_files: usize,
    #[arg(long, default_value_t = 10_000)]
    max_entries: usize,
    #[arg(long, default_value_t = 536_870_912)]
    max_compressed: u64,
    #[arg(long, default_value_t = 1_073_741_824)]
    max_uncompressed: u64,
    #[arg(long, default_value_t = 268_435_456)]
    max_member: u64,
    #[arg(long)]
    python: Option<String>,
    #[arg(long, value_name = "JSON_FILE")]
    target_matrix: Option<PathBuf>,
    #[arg(long, default_value = "none")]
    abi: String,
    #[arg(long, default_value = "any")]
    platform: String,
    #[arg(long, default_value_t = 200)]
    max_compression_ratio: u64,
}
fn main() {
    let args = Args::parse();
    let limits = Limits {
        entries: args.max_entries,
        compressed_bytes: args.max_compressed,
        uncompressed_bytes: args.max_uncompressed,
        member_bytes: args.max_member,
        max_compression_ratio: args.max_compression_ratio,
        ..Limits::default()
    };
    let targets: Vec<Target> = match args.target_matrix.as_ref() {
        Some(path) => match std::fs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
        {
            Ok(targets) => targets,
            Err(error) => {
                eprintln!("invalid target matrix: {error}");
                std::process::exit(2);
            }
        },
        None => Vec::new(),
    };
    let input = Path::new(&args.wheel);
    let mut paths = Vec::new();
    if input.is_dir() {
        match std::fs::read_dir(input) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.extension().is_some_and(|e| e == "whl") {
                        paths.push(p);
                    }
                }
                paths.sort();
                if paths.len() > args.max_files {
                    eprintln!("wheel scan exceeds --max-files limit");
                    std::process::exit(2);
                }
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2);
            }
        }
    } else {
        paths.push(PathBuf::from(input));
    }
    let mut reports = Vec::new();
    let mut errors = Vec::new();
    let mut failed = false;
    let mut io_failed = false;
    for path in paths {
        match audit_path(&path, &limits) {
            Ok(mut report) => {
                if !targets.is_empty() {
                    evaluate_targets(&mut report, &targets);
                } else if let Some(python) = args.python.as_deref() {
                    plan_compatibility(&mut report, python, &args.abi, &args.platform);
                }
                failed |= !report.valid;
                reports.push(report);
            }
            Err(error) => {
                let report = serde_json::json!({"wheel": path.file_name().and_then(|n| n.to_str()).unwrap_or(""), "valid": false, "findings": [{"severity":"error","code":"archive_error","path":null,"message":error}]});
                errors.push(report);
                failed = true;
                io_failed = true;
            }
        }
    }
    if reports.is_empty() && !errors.is_empty() {
        println!("{}", serde_json::to_string(&errors[0]).unwrap());
    } else if reports.is_empty() {
        println!("[]");
    } else if !input.is_dir() && reports.len() == 1 {
        println!(
            "{}",
            serde_json::to_string(&reports[0]).expect("report serializes")
        );
    } else {
        println!(
            "{}",
            serde_json::to_string(&reports).expect("reports serialize")
        );
    }
    if io_failed {
        std::process::exit(2);
    }
    if failed {
        std::process::exit(1);
    }
}
