use embedding_drift_monitor::{
    compare, compare_slice, ingest_with_options, validate_summary, write_json, IngestOptions,
    MissingValuePolicy, Policy, Summary,
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    env,
    fs::File,
    io::{BufReader, BufWriter},
    path::Path,
    process::ExitCode,
};

const DEFAULT_MAX_SAMPLES: u64 = 1_000_000;
const DEFAULT_MAX_LINE_BYTES: usize = 1_000_000;
const DEFAULT_BINS: usize = 64;
const DEFAULT_PROJECTIONS: usize = 16;
const DEFAULT_MAX_SLICES: usize = 64;
const DEFAULT_SEED: u64 = 0x304;

#[derive(Debug)]
struct Arguments {
    positional: Vec<String>,
    options: BTreeMap<String, String>,
}

#[derive(Debug)]
struct RunOptions {
    bins: usize,
    projections: usize,
    seed: u64,
    ingest: IngestOptions,
    policy: Policy,
}

#[derive(Serialize)]
struct SweepPoint {
    threshold: f64,
    report: serde_json::Value,
}

#[derive(Serialize)]
struct SweepOutput {
    metric: String,
    slice: Option<String>,
    points: Vec<SweepPoint>,
}

fn usage() -> &'static str {
    "usage:\n  embedding-drift-monitor baseline <dimension> <input.jsonl> <baseline.json> [OPTIONS]\n  embedding-drift-monitor update <baseline.json> <input.jsonl> <current.json> [OPTIONS]\n  embedding-drift-monitor compare <baseline.json> <current.json|input.jsonl> [OPTIONS]\n  embedding-drift-monitor sweep <baseline.json> <current.json|input.jsonl> --metric METRIC --values CSV [OPTIONS]\n  embedding-drift-monitor benchmark [samples]\n\nOPTIONS:\n  --bins N --projections N --seed N --max-samples N --max-line-bytes N\n  --max-slices N --slice-field FIELD --missing reject|drop-row|zero\n  --slice LABEL --min-samples N --mean-shift X --variance-ratio X\n  --cosine-shift X --psi X --wasserstein X --mmd X --projection-shift X\n\nMETRIC is mean, variance, cosine, psi, wasserstein, mmd, or projection.\n"
}

fn parse_arguments(args: &[String]) -> Result<Arguments, String> {
    let mut positional = Vec::new();
    let mut options = BTreeMap::new();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if let Some(raw) = arg.strip_prefix("--") {
            if raw.is_empty() {
                return Err("empty option name".into());
            }
            let (name, inline_value) = match raw.split_once('=') {
                Some((name, value)) => (name, Some(value.to_string())),
                None => (raw, None),
            };
            let value = if let Some(value) = inline_value {
                value
            } else {
                index += 1;
                args.get(index)
                    .filter(|value| !value.starts_with("--"))
                    .ok_or_else(|| format!("option --{name} requires a value"))?
                    .clone()
            };
            if options.insert(name.to_string(), value).is_some() {
                return Err(format!("option --{name} was supplied more than once"));
            }
        } else {
            positional.push(arg.clone());
        }
        index += 1;
    }
    Ok(Arguments {
        positional,
        options,
    })
}

fn parse_number<T>(name: &str, value: &str) -> Result<T, String>
where
    T: std::str::FromStr,
{
    value
        .parse::<T>()
        .map_err(|_| format!("invalid value for --{name}: {value}"))
}

fn parse_seed(value: &str) -> Result<u64, String> {
    if let Some(hex) = value.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).map_err(|_| format!("invalid seed: {value}"))
    } else {
        parse_number("seed", value)
    }
}

fn parse_threshold(name: &str, value: &str) -> Result<f64, String> {
    let parsed = parse_number::<f64>(name, value)?;
    if !parsed.is_finite() || parsed <= 0.0 {
        return Err(format!("--{name} must be positive and finite"));
    }
    Ok(parsed)
}

fn run_options(arguments: &Arguments) -> Result<RunOptions, String> {
    let mut policy = Policy::default();
    let min_samples = arguments.options.get("min-samples");
    if let Some(value) = min_samples {
        policy.min_samples = parse_number("min-samples", value)?;
    }
    for (name, value, field) in [
        ("mean-shift", arguments.options.get("mean-shift"), 0),
        ("variance-ratio", arguments.options.get("variance-ratio"), 1),
        ("cosine-shift", arguments.options.get("cosine-shift"), 2),
        ("psi", arguments.options.get("psi"), 3),
        ("wasserstein", arguments.options.get("wasserstein"), 4),
        ("mmd", arguments.options.get("mmd"), 5),
        (
            "projection-shift",
            arguments.options.get("projection-shift"),
            6,
        ),
    ] {
        if let Some(value) = value {
            let threshold = parse_threshold(name, value)?;
            match field {
                0 => policy.standardized_shift = threshold,
                1 => policy.variance_ratio = threshold,
                2 => policy.centroid_cosine_shift = threshold,
                3 => policy.psi = threshold,
                4 => policy.wasserstein = threshold,
                5 => policy.sliced_mmd = threshold,
                6 => policy.projection_shift = threshold,
                _ => unreachable!(),
            }
        }
    }

    let mut ingest = IngestOptions {
        max_samples: DEFAULT_MAX_SAMPLES,
        max_line_bytes: DEFAULT_MAX_LINE_BYTES,
        max_slices: DEFAULT_MAX_SLICES,
        ..IngestOptions::default()
    };
    if let Some(value) = arguments.options.get("max-samples") {
        ingest.max_samples = parse_number("max-samples", value)?;
    }
    if let Some(value) = arguments.options.get("max-line-bytes") {
        ingest.max_line_bytes = parse_number("max-line-bytes", value)?;
    }
    if let Some(value) = arguments.options.get("slice-field") {
        ingest.slice_field = Some(value.clone());
    }
    if let Some(value) = arguments.options.get("max-slices") {
        ingest.max_slices = parse_number("max-slices", value)?;
    }
    ingest.missing_policy = match arguments
        .options
        .get("missing")
        .map(String::as_str)
        .unwrap_or("reject")
    {
        "reject" => MissingValuePolicy::Reject,
        "drop-row" => MissingValuePolicy::DropRow,
        "zero" => MissingValuePolicy::Zero,
        value => return Err(format!("unknown missing-value policy: {value}")),
    };

    Ok(RunOptions {
        bins: option_number(arguments, "bins", DEFAULT_BINS)?,
        projections: option_number(arguments, "projections", DEFAULT_PROJECTIONS)?,
        seed: arguments
            .options
            .get("seed")
            .map(|value| parse_seed(value))
            .transpose()?
            .unwrap_or(DEFAULT_SEED),
        ingest,
        policy,
    })
}

fn option_number<T>(arguments: &Arguments, name: &str, default: T) -> Result<T, String>
where
    T: std::str::FromStr,
{
    arguments
        .options
        .get(name)
        .map(|value| parse_number(name, value))
        .transpose()
        .map(|value| value.unwrap_or(default))
}

fn reject_unknown_options(arguments: &Arguments) -> Result<(), String> {
    const ALLOWED: &[&str] = &[
        "bins",
        "projections",
        "seed",
        "max-samples",
        "max-line-bytes",
        "max-slices",
        "slice-field",
        "missing",
        "slice",
        "min-samples",
        "mean-shift",
        "variance-ratio",
        "cosine-shift",
        "psi",
        "wasserstein",
        "mmd",
        "projection-shift",
        "metric",
        "values",
    ];
    if let Some(name) = arguments
        .options
        .keys()
        .find(|name| !ALLOWED.contains(&name.as_str()))
    {
        return Err(format!("unknown option --{name}"));
    }
    Ok(())
}

fn reject_irrelevant_options(command: &str, arguments: &Arguments) -> Result<(), String> {
    for name in arguments.options.keys() {
        let is_sweep_option = matches!(name.as_str(), "metric" | "values");
        let is_slice_option = name == "slice";
        if is_sweep_option && command != "sweep" {
            return Err(format!("option --{name} is only valid for sweep"));
        }
        if is_slice_option && !matches!(command, "compare" | "slice-compare" | "sweep") {
            return Err(format!("option --{name} is only valid for comparison"));
        }
        if matches!(command, "update" | "compare" | "slice-compare" | "sweep")
            && matches!(name.as_str(), "bins" | "projections" | "seed")
        {
            return Err(format!(
                "option --{name} is only valid for baseline creation"
            ));
        }
    }
    Ok(())
}

fn read_summary(path: &str) -> Result<Summary, String> {
    let file = File::open(path).map_err(|error| format!("{path}: {error}"))?;
    let summary: Summary = serde_json::from_reader(BufReader::new(file))
        .map_err(|error| format!("{path}: {error}"))?;
    validate_summary(&summary).map_err(|error| format!("{path}: {error}"))?;
    Ok(summary)
}

fn summary_for(reference: &Summary) -> Result<Summary, String> {
    let bins = reference
        .histograms
        .first()
        .ok_or_else(|| "baseline has no histograms".to_string())?
        .counts
        .len();
    Summary::with_limits(
        reference.dimension,
        bins,
        reference.projection_count,
        reference.projection_seed,
        reference.max_slices,
    )
}

fn ingest_options_for_summary(options: &RunOptions, summary: &Summary) -> IngestOptions {
    IngestOptions {
        max_samples: options.ingest.max_samples,
        max_line_bytes: options.ingest.max_line_bytes,
        missing_policy: options.ingest.missing_policy,
        slice_field: options.ingest.slice_field.clone(),
        max_slices: summary.max_slices,
    }
}

fn read_current(reference: &Summary, path: &str, options: &RunOptions) -> Result<Summary, String> {
    if Path::new(path).extension().and_then(|part| part.to_str()) == Some("json") {
        return read_summary(path);
    }
    let mut current = summary_for(reference)?;
    let file = File::open(path).map_err(|error| format!("{path}: {error}"))?;
    let ingest_options = ingest_options_for_summary(options, &current);
    ingest_with_options(BufReader::new(file), &mut current, &ingest_options)
        .map_err(|error| format!("{path}: {error}"))?;
    validate_summary(&current)?;
    Ok(current)
}

fn write_summary(path: &str, summary: &Summary) -> Result<(), String> {
    let file = File::create(path).map_err(|error| format!("{path}: {error}"))?;
    write_json(BufWriter::new(file), summary).map_err(|error| format!("{path}: {error}"))
}

fn build_baseline(arguments: &Arguments, options: &RunOptions) -> Result<(), String> {
    if arguments.positional.len() != 3 {
        return Err("baseline requires dimension, input JSONL, and output summary".into());
    }
    let dimension = parse_number::<usize>("dimension", &arguments.positional[0])?;
    let mut summary = Summary::with_limits(
        dimension,
        options.bins,
        options.projections,
        options.seed,
        options.ingest.max_slices,
    )?;
    let file = File::open(&arguments.positional[1])
        .map_err(|error| format!("{}: {error}", arguments.positional[1]))?;
    ingest_with_options(BufReader::new(file), &mut summary, &options.ingest)?;
    if summary.count == 0 {
        return Err("input contains no accepted embeddings".into());
    }
    validate_summary(&summary)?;
    write_summary(&arguments.positional[2], &summary)
}

fn update_summary(arguments: &Arguments, options: &RunOptions) -> Result<(), String> {
    if arguments.positional.len() != 3 {
        return Err("update requires baseline, input JSONL, and output summary".into());
    }
    let reference = read_summary(&arguments.positional[0])?;
    let mut current = summary_for(&reference)?;
    let file = File::open(&arguments.positional[1])
        .map_err(|error| format!("{}: {error}", arguments.positional[1]))?;
    let ingest_options = ingest_options_for_summary(options, &current);
    ingest_with_options(BufReader::new(file), &mut current, &ingest_options)?;
    if current.count == 0 {
        return Err("input contains no accepted embeddings".into());
    }
    validate_summary(&current)?;
    write_summary(&arguments.positional[2], &current)
}

fn compare_summaries(
    reference: &Summary,
    current: &Summary,
    policy: &Policy,
    slice: Option<&str>,
) -> Result<serde_json::Value, String> {
    let report = match slice {
        Some(label) => compare_slice(reference, current, policy, label)?,
        None => compare(reference, current, policy)?,
    };
    serde_json::to_value(report).map_err(|error| error.to_string())
}

fn compare_command(arguments: &Arguments, options: &RunOptions) -> Result<u8, String> {
    if arguments.positional.len() != 2 {
        return Err("compare requires baseline and current summary or JSONL".into());
    }
    let reference = read_summary(&arguments.positional[0])?;
    let current = read_current(&reference, &arguments.positional[1], options)?;
    let slice = arguments.options.get("slice").map(String::as_str);
    let report = compare_summaries(&reference, &current, &options.policy, slice)?;
    let status = report
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    write_json(std::io::stdout(), &report)?;
    Ok(if status == "drift_detected" { 1 } else { 0 })
}

fn set_sweep_threshold(policy: &mut Policy, metric: &str, threshold: f64) -> Result<(), String> {
    match metric {
        "mean" => policy.standardized_shift = threshold,
        "variance" => policy.variance_ratio = threshold,
        "cosine" => policy.centroid_cosine_shift = threshold,
        "psi" => policy.psi = threshold,
        "wasserstein" => policy.wasserstein = threshold,
        "mmd" => policy.sliced_mmd = threshold,
        "projection" => policy.projection_shift = threshold,
        _ => return Err(format!("unsupported sweep metric: {metric}")),
    }
    Ok(())
}

fn sweep_command(arguments: &Arguments, options: &RunOptions) -> Result<u8, String> {
    if arguments.positional.len() != 2 {
        return Err("sweep requires baseline and current summary or JSONL".into());
    }
    let metric = arguments
        .options
        .get("metric")
        .ok_or_else(|| "sweep requires --metric".to_string())?;
    let values = arguments
        .options
        .get("values")
        .ok_or_else(|| "sweep requires --values CSV".to_string())?;
    let thresholds = values
        .split(',')
        .map(|value| parse_threshold("values", value.trim()))
        .collect::<Result<Vec<_>, _>>()?;
    if thresholds.is_empty() {
        return Err("sweep requires at least one threshold".into());
    }
    let reference = read_summary(&arguments.positional[0])?;
    let current = read_current(&reference, &arguments.positional[1], options)?;
    let slice = arguments.options.get("slice").cloned();
    let mut points = Vec::with_capacity(thresholds.len());
    for threshold in thresholds {
        let mut policy = options.policy.clone();
        set_sweep_threshold(&mut policy, metric, threshold)?;
        let report = compare_summaries(&reference, &current, &policy, slice.as_deref())?;
        points.push(SweepPoint { threshold, report });
    }
    let output = SweepOutput {
        metric: metric.clone(),
        slice,
        points,
    };
    write_json(std::io::stdout(), &output)?;
    Ok(0)
}

fn benchmark(samples: usize) -> Result<(), String> {
    let mut summary = Summary::with_sketch(32, DEFAULT_BINS, DEFAULT_PROJECTIONS, DEFAULT_SEED)?;
    let retained_bytes_before = summary.retained_bytes();
    for sample in 0..samples {
        let vector = (0..32)
            .map(|dimension| {
                (((sample * 1_103_515_245 + dimension * 12_345) % 65_536) as f64) / 32_768.0 - 1.0
            })
            .collect::<Vec<_>>();
        summary.add(&vector, samples.max(1) as u64)?;
    }
    let output = serde_json::json!({
        "samples": summary.count,
        "retained_bytes": summary.retained_bytes(),
        "retained_bytes_before": retained_bytes_before,
        "bytes_per_sample_retained": if samples == 0 { 0.0 } else { summary.retained_bytes() as f64 / samples as f64 },
    });
    write_json(std::io::stdout(), &output)
}

fn run() -> Result<u8, String> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let Some((command, rest)) = args.split_first() else {
        return Err(usage().into());
    };
    if command == "--help" || command == "help" {
        print!("{}", usage());
        return Ok(0);
    }
    if rest
        .iter()
        .any(|argument| argument == "--help" || argument == "-h")
    {
        print!("{}", usage());
        return Ok(0);
    }
    if command == "benchmark" {
        let count = match rest {
            [] => 100_000,
            [value] => parse_number::<usize>("samples", value)?,
            _ => return Err("benchmark accepts at most one sample count".into()),
        };
        benchmark(count)?;
        return Ok(0);
    }

    let arguments = parse_arguments(rest)?;
    reject_unknown_options(&arguments)?;
    reject_irrelevant_options(command, &arguments)?;
    let options = run_options(&arguments)?;
    match command.as_str() {
        "baseline" | "fit" => {
            build_baseline(&arguments, &options)?;
            Ok(0)
        }
        "update" => {
            update_summary(&arguments, &options)?;
            Ok(0)
        }
        "compare" => compare_command(&arguments, &options),
        "slice-compare" => {
            if !arguments.options.contains_key("slice") {
                return Err("slice-compare requires --slice LABEL".into());
            }
            compare_command(&arguments, &options)
        }
        "sweep" => sweep_command(&arguments, &options),
        _ => Err(format!("unknown command: {command}\n{}", usage())),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("embedding-drift-monitor: {error}");
            ExitCode::from(2)
        }
    }
}
