use gpu_memory_pool_planner::{parse_trace, replay, Config, Event, Strategy, Trace};
use serde::Serialize;
use std::env;
use std::fs;
use std::io::{self, Read};
use std::process;

#[derive(Serialize)]
struct Report { results: Vec<gpu_memory_pool_planner::Metrics> }

fn main() {
    if let Err(error) = run() { eprintln!("error: {error}"); process::exit(2); }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--generate") {
        if args.len() != 5 { return Err("usage: gpu-memory-pool-planner --generate SEED EVENTS MAX_SIZE CAPACITY".into()); }
        let trace = generate(args[1].parse()?, args[2].parse()?, args[3].parse()?, args[4].parse()?);
        println!("{}", serde_json::to_string_pretty(&trace)?);
        return Ok(());
    }
    let (trace, config) = match args.as_slice() {
        [path] if path == "-" => { let mut bytes = Vec::new(); io::stdin().read_to_end(&mut bytes)?; (parse_trace(&bytes)?, Config::default()) }
        [path] => (read_trace(path)?, Config::default()),
        [path, config_path] => {
            let config: Config = serde_json::from_slice(&fs::read(config_path)?)?;
            (read_trace(path)?, config)
        }
        _ => return Err("usage: gpu-memory-pool-planner TRACE.json [CONFIG.json] | --generate SEED EVENTS MAX_SIZE CAPACITY".into()),
    };
    let mut results = Vec::new();
    for strategy in [Strategy::BestFit, Strategy::SizeClass] {
        let mut selected = config.clone(); selected.strategy = strategy;
        results.push(replay(&trace, &selected)?);
    }
    println!("{}", serde_json::to_string_pretty(&Report { results })?);
    Ok(())
}

fn read_trace(path: &str) -> Result<Trace, Box<dyn std::error::Error>> {
    let bytes = fs::read(path)?;
    Ok(parse_trace(&bytes)?)
}

fn generate(seed: u64, count: usize, max_size: u64, capacity: u64) -> Trace {
    let mut state = seed.max(1);
    let mut events = Vec::with_capacity(count);
    let mut live = Vec::new();
    let mut next_id = 0_u64;
    for _ in 0..count {
        state ^= state << 13; state ^= state >> 7; state ^= state << 17;
        if !live.is_empty() && state.is_multiple_of(4) {
            let slot = (state as usize) % live.len();
            let id = live.swap_remove(slot);
            events.push(Event::Free { id, stream: Some(format!("stream-{}", (state >> 8) % 4)) });
        } else {
            next_id += 1;
            let size = (state % max_size.max(1)).saturating_add(1);
            events.push(Event::Allocate { id: next_id, size: size.min(capacity.max(1)), stream: Some(format!("stream-{}", (state >> 8) % 4)) });
            live.push(next_id);
        }
    }
    for id in live { events.push(Event::Free { id, stream: None }); }
    Trace { events }
}
