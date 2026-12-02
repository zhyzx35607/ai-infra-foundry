use gpu_memory_fragmentation_planner::{parse_trace, simulate, synthetic_trace, Policy};
use std::{
    env,
    fs::File,
    io::{self, Read},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let (capacity, events) = if args.first().map(String::as_str) == Some("--generate") {
        if args.len() != 4 {
            return Err(
                "usage: gpu-memory-fragmentation-planner --generate CAPACITY SEED EVENTS".into(),
            );
        }
        let capacity = args[1].parse()?;
        let seed = args[2].parse()?;
        let count = args[3].parse()?;
        (capacity, synthetic_trace(seed, count, capacity)?)
    } else {
        if args.len() > 2 {
            return Err("usage: gpu-memory-fragmentation-planner [TRACE.jsonl [CAPACITY]]".into());
        }
        let capacity = args
            .get(1)
            .map(|s| s.parse())
            .transpose()?
            .unwrap_or(8 * 1024 * 1024 * 1024u64);
        let mut input = String::new();
        if let Some(path) = args.first() {
            File::open(path)?
                .take((16 * 1024 * 1024 + 1) as u64)
                .read_to_string(&mut input)?;
        } else {
            io::stdin()
                .take((16 * 1024 * 1024 + 1) as u64)
                .read_to_string(&mut input)?;
        }
        if input.len() > 16 * 1024 * 1024 {
            return Err("trace exceeds byte limit".into());
        }
        (capacity, parse_trace(input.as_bytes(), capacity)?)
    };
    let reports = [
        simulate(&events, capacity, Policy::FirstFit)?,
        simulate(&events, capacity, Policy::BestFit)?,
    ];
    println!("{}", serde_json::to_string_pretty(&reports)?);
    Ok(())
}
