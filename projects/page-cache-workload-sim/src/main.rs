use page_cache_workload_sim::{build_trace, simulate, Config, Trace, WorkloadKind, Policy};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{env, fs, process};

#[derive(Deserialize)]
struct Request {
    trace: Trace,
    #[serde(default)]
    config: Option<Config>,
    #[serde(default)]
    sweep_cache_pages: Vec<usize>,
}

fn run() -> Result<Value, Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 { return Err("usage: page-cache-workload-sim <request.json> (use - for stdin)".into()); }
    let input = if args[1] == "-" { use std::io::Read; let mut s = String::new(); std::io::stdin().read_to_string(&mut s)?; s } else { fs::read_to_string(&args[1])? };
    let req: Request = serde_json::from_str(&input)?;
    let pages = build_trace(&req.trace)?;
    if !req.sweep_cache_pages.is_empty() {
        let base = req.config.unwrap_or(Config { cache_pages: 0, page_size_bytes: 4096, readahead_pages: 0, policy: Policy::Lru });
        let results = req.sweep_cache_pages.iter().map(|&size| {
            let mut config = base.clone(); config.cache_pages = size;
            simulate(&pages, &config).map(|metrics| json!({"cache_pages": size, "metrics": metrics}))
        }).collect::<Result<Vec<_>, _>>()?;
        Ok(json!({"trace_pages": pages.len(), "sweep": results}))
    } else {
        let config = req.config.ok_or("config is required unless sweep_cache_pages is provided")?;
        Ok(json!({"trace_pages": pages.len(), "metrics": simulate(&pages, &config)?}))
    }
}

fn main() {
    // Keep imports of the workload enums visible in CLI help/schema documentation.
    let _supported = (WorkloadKind::Sequential, WorkloadKind::Random, WorkloadKind::Mixed);
    match run() {
        Ok(value) => println!("{}", serde_json::to_string_pretty(&value).expect("JSON serialization")),
        Err(err) => { eprintln!("error: {err}"); process::exit(2); }
    }
}
