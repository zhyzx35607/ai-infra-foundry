use otel_cardinality_budget::{
    estimate::{estimate, EstimateConfig},
    otlp::{parse_otlp_json, ParseLimits, DEFAULT_MAX_INPUT_BYTES},
};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Read},
    path::PathBuf,
    process,
};

struct Options {
    input: Option<PathBuf>,
    max_bytes: usize,
    config: EstimateConfig,
}

fn main() {
    let options = match parse_args(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(message) => {
            eprintln!(
                "{message}\n\nUsage: otel-cardinality-budget [OPTIONS] [FILE]\n\
              --budget N --top N --bucket-limit N --max-bytes N\n\
              --include-resource KEYS --exclude-resource KEYS\n\
              --include-datapoint KEYS --exclude-datapoint KEYS"
            );
            process::exit(2);
        }
    };
    let bytes = match read_bounded(options.input.as_ref(), options.max_bytes) {
        Ok(bytes) => bytes,
        Err(error) => {
            emit_error("input", error);
            process::exit(2);
        }
    };
    let metrics = match parse_otlp_json(
        &bytes,
        ParseLimits {
            max_bytes: options.max_bytes,
        },
    ) {
        Ok(metrics) => metrics,
        Err(error) => {
            emit_error("parse", error.to_string());
            process::exit(2);
        }
    };
    let report = estimate(&metrics.resources, &options.config);
    let mut output = serde_json::to_value(report).unwrap_or_else(|_| json!({}));
    if let Value::Object(ref mut object) = output {
        object.insert("ok".to_owned(), Value::Bool(true));
    }
    println!(
        "{}",
        serde_json::to_string(&output).unwrap_or_else(|_| "{}".to_owned())
    );
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        input: None,
        max_bytes: DEFAULT_MAX_INPUT_BYTES,
        config: EstimateConfig::default(),
    };
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--budget" => options.config.budget = Some(parse_usize(&mut args, "--budget")?),
            "--top" => options.config.top_n = parse_usize(&mut args, "--top")?,
            "--bucket-limit" => {
                options.config.bucket_limit = parse_usize(&mut args, "--bucket-limit")?
            }
            "--max-bytes" => options.max_bytes = parse_usize(&mut args, "--max-bytes")?,
            "--include-resource" => {
                options.config.resource_attributes.include =
                    Some(parse_keys(&mut args, "--include-resource")?)
            }
            "--exclude-resource" => {
                options.config.resource_attributes.exclude =
                    parse_keys(&mut args, "--exclude-resource")?
            }
            "--include-datapoint" => {
                options.config.data_point_attributes.include =
                    Some(parse_keys(&mut args, "--include-datapoint")?)
            }
            "--exclude-datapoint" => {
                options.config.data_point_attributes.exclude =
                    parse_keys(&mut args, "--exclude-datapoint")?
            }
            "-h" | "--help" => return Err("help requested".to_owned()),
            value if value.starts_with('-') => return Err(format!("unknown option: {value}")),
            value => {
                if options.input.replace(PathBuf::from(value)).is_some() {
                    return Err("only one input file may be specified".to_owned());
                }
            }
        }
    }
    Ok(options)
}

fn parse_usize(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<usize, String> {
    args.next()
        .ok_or_else(|| format!("missing value for {flag}"))?
        .parse::<usize>()
        .map_err(|_| format!("invalid value for {flag}"))
}

fn parse_keys(
    args: &mut impl Iterator<Item = String>,
    flag: &str,
) -> Result<BTreeSet<String>, String> {
    let value = args
        .next()
        .ok_or_else(|| format!("missing value for {flag}"))?;
    let keys = value
        .split(',')
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
        .collect();
    Ok(keys)
}

fn read_bounded(path: Option<&PathBuf>, max_bytes: usize) -> Result<Vec<u8>, String> {
    let reader: Box<dyn Read> = match path {
        Some(path) => Box::new(
            File::open(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?,
        ),
        None => Box::new(io::stdin()),
    };
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut bytes = Vec::new();
    reader
        .take(limit)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read input: {error}"))?;
    if bytes.len() > max_bytes {
        return Err(format!("input exceeds --max-bytes limit ({max_bytes})"));
    }
    Ok(bytes)
}

fn emit_error(kind: &str, message: String) {
    println!(
        "{}",
        json!({"ok": false, "error": {"kind": kind, "message": message}})
    );
}
