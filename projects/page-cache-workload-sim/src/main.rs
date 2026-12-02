use page_cache_workload_sim::{build_trace, simulate_trace, Config, Policy, Trace, WorkloadKind};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{env, fs, io::Read, process};

const MAX_REQUEST_BYTES: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
struct Request {
    trace: Trace,
    #[serde(default)]
    config: Option<Config>,
    #[serde(default)]
    sweep_cache_pages: Vec<usize>,
    #[serde(default)]
    sweep_policies: Vec<Policy>,
}

fn run() -> Result<Value, Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        return Err("usage: page-cache-workload-sim <request.json> (use - for stdin)".into());
    }
    let mut reader: Box<dyn std::io::Read> = if args[1] == "-" {
        Box::new(std::io::stdin())
    } else {
        Box::new(fs::File::open(&args[1])?)
    };
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take((MAX_REQUEST_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err(format!("request exceeds {MAX_REQUEST_BYTES} byte limit").into());
    }
    let input = String::from_utf8(bytes)?;
    let req: Request = serde_json::from_str(&input)?;
    let pages = build_trace(&req.trace)?;
    if !req.sweep_cache_pages.is_empty() || !req.sweep_policies.is_empty() {
        let base = req.config.unwrap_or(Config {
            cache_pages: 0,
            page_size_bytes: 4096,
            readahead_pages: 0,
            policy: Policy::Lru,
        });
        let sizes = if req.sweep_cache_pages.is_empty() {
            vec![base.cache_pages]
        } else {
            req.sweep_cache_pages
        };
        let policies = if req.sweep_policies.is_empty() {
            vec![base.policy]
        } else {
            req.sweep_policies
        };
        let mut results = Vec::new();
        for size in sizes {
            for &policy in &policies {
                let mut config = base.clone();
                config.cache_pages = size;
                config.policy = policy;
                let metrics = simulate_trace(&req.trace, &config)?;
                results.push(json!({"cache_pages": size, "policy": policy, "metrics": metrics}));
            }
        }
        Ok(json!({"trace_pages": pages.len(), "sweep": results}))
    } else {
        let config = req
            .config
            .ok_or("config is required unless sweep_cache_pages is provided")?;
        Ok(json!({"trace_pages": pages.len(), "metrics": simulate_trace(&req.trace, &config)?}))
    }
}

fn main() {
    // Keep imports of the workload enums visible in CLI help/schema documentation.
    let _supported = (
        WorkloadKind::Sequential,
        WorkloadKind::Random,
        WorkloadKind::Mixed,
    );
    match run() {
        Ok(value) => println!(
            "{}",
            serde_json::to_string_pretty(&value).expect("JSON serialization")
        ),
        Err(err) => {
            eprintln!("error: {err}");
            process::exit(2);
        }
    }
}
