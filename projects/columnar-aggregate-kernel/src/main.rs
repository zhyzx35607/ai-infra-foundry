use columnar_aggregate_kernel::bench::{run, BenchConfig};
use std::process::ExitCode;

fn usage() {
    eprintln!(
        "Usage: columnar-aggregate-kernel bench [--rows N] [--seed N]\n\
         Runs deterministic null-heavy, skewed, and high-cardinality benchmarks."
    );
}

fn parse_args() -> Result<BenchConfig, String> {
    let mut args = std::env::args().skip(1);
    let command = args.next();
    if command.as_deref() == Some("--help") || command.as_deref() == Some("-h") {
        usage();
        return Err(String::new());
    }
    if command.as_deref().is_some_and(|value| value != "bench") {
        return Err(format!("unknown command: {}", command.unwrap_or_default()));
    }

    let mut config = BenchConfig::default();
    while let Some(arg) = args.next() {
        let raw = args
            .next()
            .ok_or_else(|| format!("missing value for {arg}"))?;
        match arg.as_str() {
            "--rows" => {
                config.rows = raw
                    .parse()
                    .map_err(|_| format!("invalid row count: {raw}"))?;
                if config.rows == 0 {
                    return Err("row count must be greater than zero".into());
                }
            }
            "--seed" => {
                config.seed = raw.parse().map_err(|_| format!("invalid seed: {raw}"))?;
            }
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    Ok(config)
}

fn main() -> ExitCode {
    match parse_args() {
        Ok(config) => match run(config) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("benchmark failed: {error}");
                ExitCode::FAILURE
            }
        },
        Err(error) if error.is_empty() => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            usage();
            ExitCode::from(2)
        }
    }
}
