use otel_tail_replay_planner::{parse_jsonl, replay, Config, Policy, Rule};
use std::fs::File;
use std::io::{self, BufReader};

fn main() {
    if let Err(error) = run() { eprintln!("{error}"); std::process::exit(2); }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1); let mut input = None; let mut capacity = 1_048_576usize; let mut window = 5_000_000_000u64; let mut threshold = 500_000_000u64; let mut attr = None;
    while let Some(arg) = args.next() { match arg.as_str() {
        "--input" => input = args.next(), "--capacity-bytes" => capacity = args.next().ok_or("missing capacity")?.parse()?,
        "--window-ns" => window = args.next().ok_or("missing window")?.parse()?, "--latency-ns" => threshold = args.next().ok_or("missing latency")?.parse()?,
        "--attribute" => { let v = args.next().ok_or("missing attribute key=value")?; let (k,v) = v.split_once('=').ok_or("attribute must be key=value")?; attr = Some((k.to_string(),v.to_string())); },
        "--help" | "-h" => { println!("otel-tail-replay-planner --input spans.jsonl [--capacity-bytes N] [--window-ns N] [--latency-ns N] [--attribute key=value]"); return Ok(()); },
        other => return Err(format!("unknown argument: {other}").into()),
    }}
    let reader: Box<dyn io::BufRead> = match input { Some(path) => Box::new(BufReader::new(File::open(path)?)), None => Box::new(BufReader::new(io::stdin())) };
    let spans = parse_jsonl(reader).map_err(io::Error::other)?;
    let mut rules = vec![Rule::Error, Rule::MinLatency(threshold)]; if let Some((key,value)) = attr { rules.push(Rule::Attribute { key,value }); }
    let report = replay(&spans, &Policy { name: "composite".into(), rules }, &Config { capacity_bytes: capacity, decision_window_ns: window });
    println!("{}", serde_json::to_string(&report)?); Ok(())
}
