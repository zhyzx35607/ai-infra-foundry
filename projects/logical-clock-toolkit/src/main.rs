use logical_clock_toolkit::{merge_streams, replay, NodeId};
use std::{env, fs, io::{self, Read}};

fn main() {
    if let Err(error) = run() { eprintln!("hlc-replay: {error}"); std::process::exit(2); }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 || args.len() > 3 { return Err("usage: hlc-replay <node-id> [input.jsonl]".into()); }
    let mut input = String::new();
    if let Some(path) = args.get(2) { input = fs::read_to_string(path)?; } else { io::stdin().read_to_string(&mut input)?; }
    let result = replay(NodeId::new(args[1].clone())?, &input)?;
    let merged = merge_streams(&result.streams)?;
    println!("{}", serde_json::to_string_pretty(&serde_json::json!({"version":1,"clocks":result.clocks,"merge":merged}))?);
    Ok(())
}
