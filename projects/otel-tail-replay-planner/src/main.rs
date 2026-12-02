use otel_tail_replay_planner::{parse_jsonl, replay, sweep, Config, Policy, Rule, Sweep};
use std::fs::File;
use std::io::{self, BufReader};

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut input = None;
    let mut capacity = 1_048_576usize;
    let mut window = 5_000_000_000u64;
    let mut threshold = 500_000_000u64;
    let mut attr = None;
    let mut capacities = Vec::new();
    let mut windows = Vec::new();
    let mut thresholds = Vec::new();
    let mut require_all = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => input = args.next(),
            "--capacity-bytes" => capacity = args.next().ok_or("missing capacity")?.parse()?,
            "--window-ns" => window = args.next().ok_or("missing window")?.parse()?,
            "--latency-ns" => threshold = args.next().ok_or("missing latency")?.parse()?,
            "--sweep-capacities" => {
                capacities = parse_list(&args.next().ok_or("missing capacities")?)?
            }
            "--sweep-windows-ns" => windows = parse_list(&args.next().ok_or("missing windows")?)?,
            "--sweep-latencies-ns" => {
                thresholds = parse_list(&args.next().ok_or("missing latencies")?)?
            }
            "--require-all" => require_all = true,
            "--attribute" => {
                let v = args.next().ok_or("missing attribute key=value")?;
                let (k, v) = v.split_once('=').ok_or("attribute must be key=value")?;
                attr = Some((k.to_string(), v.to_string()));
            }
            "--help" | "-h" => {
                println!("otel-tail-replay-planner --input spans.jsonl [--capacity-bytes N] [--window-ns N] [--latency-ns N] [--attribute key=value] [--require-all] [--sweep-capacities N,N] [--sweep-windows-ns N,N] [--sweep-latencies-ns N,N]");
                return Ok(());
            }
            other => return Err(format!("unknown argument: {other}").into()),
        }
    }
    let reader: Box<dyn io::BufRead> = match input {
        Some(path) => Box::new(BufReader::new(File::open(path)?)),
        None => Box::new(BufReader::new(io::stdin())),
    };
    let spans = parse_jsonl(reader).map_err(io::Error::other)?;
    let mut rules = vec![Rule::Error, Rule::MinLatency(threshold)];
    if let Some((key, value)) = attr {
        rules.push(Rule::Attribute { key, value });
    }
    let policy = Policy {
        name: "composite".into(),
        rules,
        require_all,
    };
    if !capacities.is_empty() || !windows.is_empty() || !thresholds.is_empty() {
        println!(
            "{}",
            serde_json::to_string(&sweep(
                &spans,
                &policy,
                &Sweep {
                    capacities_bytes: capacities,
                    decision_windows_ns: windows,
                    latency_thresholds_ns: thresholds
                }
            ))?
        );
    } else {
        println!(
            "{}",
            serde_json::to_string(&replay(
                &spans,
                &policy,
                &Config {
                    capacity_bytes: capacity,
                    decision_window_ns: window
                }
            ))?
        );
    }
    Ok(())
}
fn parse_list<T: std::str::FromStr>(value: &str) -> Result<Vec<T>, Box<dyn std::error::Error>>
where
    T::Err: std::error::Error + 'static,
{
    value
        .split(',')
        .map(|part| part.parse().map_err(Into::into))
        .collect()
}
