use sampling_profiler_core::diff::compare_profiles;
use sampling_profiler_core::parser::{parse, Limits};
use sampling_profiler_core::{aggregate, folded, Normalization};
use std::fs::File;
use std::io::{self, BufReader};

fn main() {
    if let Err(error) = run() {
        eprintln!("sampling-profiler: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let command = args.next().ok_or_else(usage)?;
    match command.as_str() {
        "aggregate" => aggregate_command(args.collect()),
        "compare" => compare_command(args.collect()),
        "-h" | "--help" => {
            println!("{}", usage());
            Ok(())
        }
        other => Err(format!("unknown command {other}\n{}", usage())),
    }
}

fn aggregate_command(args: Vec<String>) -> Result<(), String> {
    let mut input = None;
    let mut format = "json";
    let mut normalization = Normalization::Exact;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--format" => {
                index += 1;
                format = args.get(index).ok_or("--format requires json or folded")?;
                if format != "json" && format != "folded" {
                    return Err("--format requires json or folded".into());
                }
            }
            "--normalize" => {
                index += 1;
                normalization = parse_normalization(
                    args.get(index)
                        .ok_or("--normalize requires exact, lowercase, or strip-addresses")?,
                )?;
            }
            value if value.starts_with('-') && value != "-" => {
                return Err(format!("unknown option {value}"))
            }
            value if input.is_none() => input = Some(value.to_owned()),
            value => return Err(format!("unexpected argument {value}")),
        }
        index += 1;
    }
    let samples = read_samples(input.as_deref(), &Limits::default())?;
    if format == "folded" {
        println!("{}", folded(&samples, normalization));
    } else {
        let profile = aggregate(&samples, normalization);
        serde_json::to_writer_pretty(io::stdout().lock(), &profile)
            .map_err(|error| error.to_string())?;
        println!();
    }
    Ok(())
}

fn compare_command(args: Vec<String>) -> Result<(), String> {
    let mut paths = Vec::new();
    let mut normalization = Normalization::Exact;
    let mut top = 20usize;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--normalize" => {
                index += 1;
                normalization = parse_normalization(
                    args.get(index)
                        .ok_or("--normalize requires exact, lowercase, or strip-addresses")?,
                )?;
            }
            "--top" => {
                index += 1;
                top = args
                    .get(index)
                    .ok_or("--top requires a positive integer")?
                    .parse()
                    .map_err(|_| "invalid --top value")?;
            }
            value if value.starts_with('-') && value != "-" => {
                return Err(format!("unknown option {value}"))
            }
            value => paths.push(value.to_owned()),
        }
        index += 1;
    }
    if paths.len() != 2 {
        return Err("compare requires BASELINE and CANDIDATE paths".into());
    }
    if top == 0 {
        return Err("--top must be greater than zero".into());
    }
    let baseline = read_samples(Some(&paths[0]), &Limits::default())?;
    let candidate = read_samples(Some(&paths[1]), &Limits::default())?;
    let mut comparison = compare_profiles(&baseline, &candidate, normalization);
    comparison.truncate(top);
    serde_json::to_writer_pretty(io::stdout().lock(), &comparison)
        .map_err(|error| error.to_string())?;
    println!();
    Ok(())
}

fn read_samples(
    path: Option<&str>,
    limits: &Limits,
) -> Result<Vec<sampling_profiler_core::parser::Sample>, String> {
    let reader: Box<dyn io::BufRead> = match path {
        Some("-") | None => Box::new(BufReader::new(io::stdin())),
        Some(path) => Box::new(BufReader::new(
            File::open(path).map_err(|error| error.to_string())?,
        )),
    };
    let report = parse(reader, limits);
    if !report.diagnostics.is_empty() {
        for diagnostic in &report.diagnostics {
            eprintln!(
                "line {}:{} [{}] {}",
                diagnostic.line, diagnostic.column, diagnostic.kind, diagnostic.message
            );
        }
        return Err(format!(
            "input has at least {} malformed line(s)",
            report.diagnostics.len() + report.diagnostics_dropped
        ));
    }
    Ok(report.samples)
}

fn parse_normalization(value: &str) -> Result<Normalization, String> {
    match value {
        "exact" => Ok(Normalization::Exact),
        "lowercase" => Ok(Normalization::Lowercase),
        "strip-addresses" => Ok(Normalization::StripAddresses),
        _ => Err("normalization must be exact, lowercase, or strip-addresses".into()),
    }
}

fn usage() -> String {
    "Usage: sampling-profiler aggregate [FILE|-] [--format json|folded] [--normalize exact|lowercase|strip-addresses]\n       sampling-profiler compare BASELINE CANDIDATE [--normalize exact|lowercase|strip-addresses] [--top N]".into()
}
