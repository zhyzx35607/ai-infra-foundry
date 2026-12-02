use llm_prefix_cache_planner::{generate, simulate, Config, Identity, Policy, Workload, VERSION};
use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}
fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("generate") if args.len() == 7 => {
            let seed = parse(&args[1], "seed")?;
            let count = parse(&args[2], "count")?;
            let tenants = parse(&args[3], "tenants")?;
            let sharing = match args[4].as_str() { "sharing" => true, "no-sharing" => false, _ => return Err("scenario must be sharing or no-sharing".into()) };
            let prefix_len = parse(&args[5], "prefix length")?;
            let workload = generate(seed, count, tenants, sharing, prefix_len)?;
            write_jsonl(&args[6], std::iter::once(&workload))
        }
        Some("simulate") if args.len() == 6 => {
            let config: Config = read_json(&args[1])?;
            let workload = read_workload(&args[2])?;
            let identity = match args[3].as_str() { "exact" => Identity::Exact, "case-insensitive" => Identity::CaseInsensitiveText, _ => return Err("identity must be exact or case-insensitive".into()) };
            let policies = match args[4].as_str() { "all" => vec![Policy::Frequency,Policy::ReuseAware,Policy::Recency], "frequency" => vec![Policy::Frequency], "reuse-aware" => vec![Policy::ReuseAware], "recency" => vec![Policy::Recency], _ => return Err("policy must be all, frequency, reuse-aware, or recency".into()) };
            let reports = policies.iter().map(|p| simulate(&config,&workload,identity,*p)).collect::<Result<Vec<_>,_>>()?;
            write_jsonl(&args[5], reports.iter())
        }
        _ => Err("usage: llm-prefix-cache-planner generate SEED COUNT TENANTS sharing|no-sharing PREFIX_LEN OUTPUT.jsonl | simulate CONFIG.json WORKLOAD.jsonl exact|case-insensitive all|frequency|reuse-aware|recency OUTPUT.jsonl".into()),
    }
}
fn parse<T: std::str::FromStr>(value: &str, name: &str) -> Result<T, String> {
    value.parse().map_err(|_| format!("invalid {name}"))
}
fn read_json<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, String> {
    serde_json::from_reader(BufReader::new(File::open(path).map_err(io_error)?))
        .map_err(|e| format!("{path}: {e}"))
}
fn read_workload(path: &str) -> Result<Workload, String> {
    let mut lines = BufReader::new(File::open(path).map_err(io_error)?).lines();
    let line = lines
        .next()
        .ok_or("workload JSONL is empty")?
        .map_err(io_error)?;
    let workload: Workload = serde_json::from_str(&line).map_err(|e| format!("{path}: {e}"))?;
    if lines.next().is_some() {
        return Err("workload JSONL must contain one versioned workload record".into());
    }
    if workload.version != VERSION {
        return Err("unsupported workload version".into());
    }
    Ok(workload)
}
fn write_jsonl<'a, T: serde::Serialize + 'a>(
    path: &str,
    values: impl Iterator<Item = &'a T>,
) -> Result<(), String> {
    let mut out = BufWriter::new(File::create(path).map_err(io_error)?);
    for value in values {
        serde_json::to_writer(&mut out, value).map_err(|e| e.to_string())?;
        out.write_all(b"\n").map_err(io_error)?;
    }
    out.flush().map_err(io_error)
}
fn io_error(e: io::Error) -> String {
    e.to_string()
}
