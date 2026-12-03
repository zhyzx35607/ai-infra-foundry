use bloom_filter_planner::{run_sweep, HashMode, PlannerConfig};
use std::env;
use std::process::ExitCode;

const HELP: &str = "Bloom-filter sizing and workload planner\n\
Usage: bloom-filter-planner [sweep] [OPTIONS]\n\
\n\
Options:\n\
  --items N                 Expected distinct inserted keys (default: 10000)\n\
  --target-fpr RATE         Target false-positive probability (default: 0.01)\n\
  --max-memory-bytes N      Maximum candidate allocation (default: 1048576)\n\
  --queries N               Absent-key queries per candidate (default: 20000)\n\
  --seed N                  Reproducible workload/hash seed (default: 7)\n\
  --hash-mode MODE          double-hash or enhanced-double-hash\n\
  --bit-budgets CSV         Explicit candidate bit counts\n\
  --hash-counts CSV         Explicit candidate hash counts\n\
  -h, --help                Show this help\n";

fn main() -> ExitCode {
    match execute() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}

fn execute() -> Result<(), Box<dyn std::error::Error>> {
    let mut config = PlannerConfig::default();
    let mut args = env::args().skip(1);
    while let Some(argument) = args.next() {
        if argument == "sweep" {
            continue;
        }
        if argument == "--help" || argument == "-h" {
            println!("{HELP}");
            return Ok(());
        }
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {argument}"))?;
        match argument.as_str() {
            "--items" => config.expected_items = value.parse()?,
            "--target-fpr" => config.target_false_positive_rate = value.parse()?,
            "--max-memory-bytes" => config.max_memory_bytes = value.parse()?,
            "--queries" => config.negative_queries = value.parse()?,
            "--seed" => config.seed = value.parse()?,
            "--hash-mode" => {
                config.hash_mode = match value.as_str() {
                    "double-hash" => HashMode::DoubleHash,
                    "enhanced-double-hash" => HashMode::EnhancedDoubleHash,
                    _ => {
                        return Err(format!(
                            "unknown hash mode {value:?}; use double-hash or enhanced-double-hash"
                        )
                        .into())
                    }
                };
            }
            "--bit-budgets" => config.candidate_bit_budgets = Some(parse_csv(&value)?),
            "--hash-counts" => config.candidate_hash_counts = Some(parse_csv(&value)?),
            _ => return Err(format!("unknown option {argument:?}; use --help for options").into()),
        }
    }
    let report = run_sweep(&config)?;
    println!("{}", report.to_json());
    Ok(())
}

fn parse_csv<T: std::str::FromStr>(value: &str) -> Result<Vec<T>, Box<dyn std::error::Error>>
where
    T::Err: std::error::Error + 'static,
{
    value.split(',').map(|part| Ok(part.parse()?)).collect()
}
