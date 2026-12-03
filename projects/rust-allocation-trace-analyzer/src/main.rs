use std::{
    env,
    fs::File,
    io::{self, BufReader, Write},
    path::PathBuf,
    process::ExitCode,
    str::FromStr,
};

use rust_allocation_trace_analyzer::{
    analyze_reader,
    generator::{write_jsonl, Profile, MAX_GENERATED_ALLOCATIONS},
    AnalyzerConfig,
};

fn usage() -> &'static str {
    "Usage:\n  rust-allocation-trace-analyzer analyze INPUT [--max-events N] [--max-live N] [--max-groups N] [--max-line-bytes N] [--short-lifetime-ns N] [--leak-age-ns N]\n  rust-allocation-trace-analyzer generate --profile churn|retained|mixed|incomplete --seed N --allocations N"
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let command = args.next().ok_or_else(|| usage().to_owned())?;
    match command.as_str() {
        "analyze" => run_analyze(args.collect()),
        "generate" => run_generate(args.collect()),
        "--help" | "-h" | "help" => {
            println!("{}", usage());
            Ok(())
        }
        _ => Err(format!("unknown command {command:?}\n{}", usage())),
    }
}

fn run_analyze(args: Vec<String>) -> Result<(), String> {
    let mut args = args.into_iter();
    let input = args.next().ok_or_else(|| usage().to_owned())?;
    let mut config = AnalyzerConfig::default();
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--max-events" => {
                config.max_events = parse_next(&mut args, "--max-events")?;
            }
            "--max-live" => {
                config.max_live_allocations = parse_next(&mut args, "--max-live")?;
            }
            "--max-groups" => {
                config.max_groups = parse_next(&mut args, "--max-groups")?;
            }
            "--max-line-bytes" => {
                config.max_line_bytes = parse_next(&mut args, "--max-line-bytes")?;
            }
            "--short-lifetime-ns" => {
                config.short_lifetime_ns = parse_next(&mut args, "--short-lifetime-ns")?;
            }
            "--leak-age-ns" => {
                config.suspected_leak_age_ns = parse_next(&mut args, "--leak-age-ns")?;
            }
            _ => return Err(format!("unexpected analyze argument {flag:?}")),
        }
    }

    let reader: Box<dyn io::BufRead> = if input == "-" {
        Box::new(BufReader::new(io::stdin()))
    } else {
        let path = PathBuf::from(input);
        let file = File::open(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        Box::new(BufReader::new(file))
    };
    let report = analyze_reader(reader, config).map_err(|error| error.to_string())?;
    let stdout = io::stdout();
    let mut output = stdout.lock();
    output
        .write_all(report.to_json_pretty().as_bytes())
        .map_err(|error| error.to_string())?;
    writeln!(output).map_err(|error| error.to_string())?;
    Ok(())
}

fn run_generate(args: Vec<String>) -> Result<(), String> {
    let mut args = args.into_iter();
    let mut profile = None;
    let mut seed = None;
    let mut allocations = None;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--profile" => {
                let value = args.next().ok_or("--profile requires a value")?;
                profile = Some(Profile::from_str(&value)?);
            }
            "--seed" => seed = Some(parse_next(&mut args, "--seed")?),
            "--allocations" => allocations = Some(parse_next(&mut args, "--allocations")?),
            _ => return Err(format!("unexpected generate argument {flag:?}")),
        }
    }
    let profile = profile.ok_or("generate requires --profile")?;
    let seed = seed.ok_or("generate requires --seed")?;
    let allocations: usize = allocations.ok_or("generate requires --allocations")?;
    if allocations > MAX_GENERATED_ALLOCATIONS {
        return Err(format!(
            "--allocations exceeds the limit of {MAX_GENERATED_ALLOCATIONS}"
        ));
    }
    let stdout = io::stdout();
    let mut output = io::BufWriter::new(stdout.lock());
    write_jsonl(&mut output, profile, seed, allocations).map_err(|error| error.to_string())?;
    output.flush().map_err(|error| error.to_string())
}

fn parse_next<T: FromStr>(
    args: &mut impl Iterator<Item = String>,
    flag: &str,
) -> Result<T, String> {
    let value = args
        .next()
        .ok_or_else(|| format!("{flag} requires a value"))?;
    value
        .parse()
        .map_err(|_| format!("invalid value for {flag}: {value:?}"))
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
