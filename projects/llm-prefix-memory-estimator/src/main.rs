use llm_prefix_memory_estimator::{estimate, parse_jsonl_with_limits, Config, ParseLimits, Report};
use std::env;
use std::fs::File;
use std::io::{self, BufReader};

#[derive(Debug)]
struct Options {
    input: String,
    config: Config,
    limits: ParseLimits,
}

fn usage() -> &'static str {
    "Usage: llm-prefix-memory-estimator [WORKLOAD.jsonl] [options]\n\
     Read JSONL from WORKLOAD.jsonl or stdin when omitted / '-'; print a deterministic JSON report.\n\
     Options:\n\
       --bytes-per-token N       Default bytes for each token in one layer (default: 1)\n\
       --layers N                Number of layers to account for (default: 1)\n\
       --low-reuse-threshold F   Report segments at or below reuse fraction F (default: 0.1)\n\
       --top-prefixes N          Maximum shared prefixes to report (default: 10)\n\
       --max-low-reuse-segments N Maximum low-reuse segments (default: 50)\n\
       --max-line-bytes N        Maximum JSONL line size (default: 1048576)\n\
       --max-requests N          Maximum non-empty records (default: 100000)\n\
       --max-tokens-per-request N Maximum tokens per record (default: 1000000)\n\
       --max-total-tokens N      Maximum tokens across all records (default: 5000000)\n\
       -h, --help                Show this help"
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<Options>, String> {
    let mut args = args.into_iter();
    let mut input = None;
    let mut config = Config::default();
    let mut limits = ParseLimits::default();
    while let Some(argument) = args.next() {
        if argument == "-h" || argument == "--help" {
            return Ok(None);
        }
        if argument.starts_with("--") {
            let value = args
                .next()
                .ok_or_else(|| format!("missing value for {argument}"))?;
            match argument.as_str() {
                "--bytes-per-token" => {
                    config.bytes_per_token = parse_number(&argument, &value)?;
                }
                "--layers" => config.layers = parse_number(&argument, &value)?,
                "--low-reuse-threshold" => {
                    config.low_reuse_threshold = value
                        .parse()
                        .map_err(|error| format!("invalid value for {argument}: {error}"))?;
                }
                "--top-prefixes" => config.top_prefix_limit = parse_number(&argument, &value)?,
                "--max-low-reuse-segments" => {
                    config.low_reuse_segment_limit = parse_number(&argument, &value)?;
                }
                "--max-line-bytes" => limits.max_line_bytes = parse_number(&argument, &value)?,
                "--max-requests" => limits.max_requests = parse_number(&argument, &value)?,
                "--max-tokens-per-request" => {
                    limits.max_tokens_per_request = parse_number(&argument, &value)?;
                }
                "--max-total-tokens" => limits.max_total_tokens = parse_number(&argument, &value)?,
                _ => return Err(format!("unknown option: {argument}\n\n{}", usage())),
            }
        } else if input.replace(argument).is_some() {
            return Err(format!(
                "only one workload path may be provided\n\n{}",
                usage()
            ));
        }
    }
    Ok(Some(Options {
        input: input.unwrap_or_else(|| "-".into()),
        config,
        limits,
    }))
}

fn parse_number<T: std::str::FromStr>(option: &str, value: &str) -> Result<T, String>
where
    T::Err: std::fmt::Display,
{
    value
        .parse()
        .map_err(|error| format!("invalid value for {option}: {error}"))
}

fn load_report<R: io::BufRead>(reader: R, options: &Options) -> Result<Report, String> {
    let requests = parse_jsonl_with_limits(reader, options.limits)?;
    estimate(&requests, &options.config)
}

fn run() -> Result<(), String> {
    let options = match parse_args(env::args().skip(1))? {
        Some(options) => options,
        None => {
            println!("{}", usage());
            return Ok(());
        }
    };
    let report = if options.input == "-" {
        load_report(io::stdin().lock(), &options)?
    } else {
        let file = File::open(&options.input)
            .map_err(|error| format!("could not open workload {:?}: {error}", options.input))?;
        load_report(BufReader::new(file), &options)?
    };
    let json = serde_json::to_string_pretty(&report)
        .map_err(|error| format!("could not serialize report: {error}"))?;
    println!("{json}");
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
