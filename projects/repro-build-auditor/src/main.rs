use clap::Parser;
use repro_build_auditor::{compare, load, Limits, Normalize};
use serde::Serialize;
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "Compare build artifacts without extracting archives")]
struct Args {
    #[arg(long)]
    before: PathBuf,
    #[arg(long)]
    after: PathBuf,
    #[arg(long)]
    normalize_timestamps: bool,
    #[arg(long)]
    normalize_ownership: bool,
    #[arg(long, default_value_t = 100_000)]
    max_entries: usize,
    #[arg(long, default_value_t = 8 * 1024 * 1024 * 1024u64)]
    max_expanded_bytes: u64,
    #[arg(long, default_value_t = 4096)]
    max_path_bytes: usize,
}

#[derive(Serialize)]
struct Report {
    before: String,
    after: String,
    #[serde(flatten)]
    comparison: repro_build_auditor::Comparison,
}

fn main() {
    let args = Args::parse();
    let limits = Limits {
        max_entries: args.max_entries,
        max_expanded_bytes: args.max_expanded_bytes,
        max_path_bytes: args.max_path_bytes,
    };
    let result = load(&args.before, &limits)
        .and_then(|before| load(&args.after, &limits).map(|after| (before, after)));
    match result {
        Ok((before, after)) => {
            let comparison = compare(
                &before,
                &after,
                &Normalize {
                    timestamps: args.normalize_timestamps,
                    ownership: args.normalize_ownership,
                },
            );
            let report = Report {
                before: args.before.display().to_string(),
                after: args.after.display().to_string(),
                comparison,
            };
            println!(
                "{}",
                serde_json::to_string(&report).expect("report serializes")
            );
        }
        Err(error) => {
            eprintln!("repro-build-auditor: {error}");
            std::process::exit(1);
        }
    }
}
