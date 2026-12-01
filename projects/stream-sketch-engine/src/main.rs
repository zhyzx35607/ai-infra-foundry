use std::io::{self, BufRead};
use stream_sketch_engine::{
    generated_workload, replay, throughput, Event, FrequencyConfig, HllConfig,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let mut events = if args.get(1).map(String::as_str) == Some("generate") {
        generated_workload(
            number_u64(&args, 2, 7)?,
            number(&args, 3, 100_000)?,
            number(&args, 4, 10_000)?,
        )
    } else {
        let mut events = Vec::new();
        for line in io::stdin().lock().lines() {
            events.push(serde_json::from_str::<Event>(&line?)?);
        }
        events
    };
    let partitions = number(&args, 5, 1)?;
    if partitions == 0 {
        return Err("partitions must be positive".into());
    }
    let hll = HllConfig {
        precision: 12,
        seed: 17,
    };
    let frequency = FrequencyConfig {
        width: 2048,
        depth: 5,
        seed: 17,
        max_counter: u64::MAX,
    };
    let started = std::time::Instant::now();
    let report = replay(&events, hll, frequency, partitions)?;
    let measured_throughput = throughput(events.len(), started.elapsed());
    println!("{}", serde_json::to_string(&report)?);
    eprintln!(
        "events_per_second={}",
        measured_throughput.events_per_second
    );
    events.clear();
    Ok(())
}

fn number(
    args: &[String],
    index: usize,
    default: usize,
) -> Result<usize, Box<dyn std::error::Error>> {
    Ok(args
        .get(index)
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(default))
}

fn number_u64(
    args: &[String],
    index: usize,
    default: u64,
) -> Result<u64, Box<dyn std::error::Error>> {
    Ok(args
        .get(index)
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(default))
}
