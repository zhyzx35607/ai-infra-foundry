use causal_clock_engine::{HybridClock, Timestamp};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{self, BufRead};
use std::sync::Arc;

#[derive(Deserialize)]
struct InputEvent {
    node: u64,
    event: String,
    physical_ms: u64,
    #[serde(default)]
    observes: Option<Timestamp>,
    #[serde(default)]
    depends_on: Option<String>,
}

#[derive(Serialize)]
struct OutputEvent {
    node: u64,
    event: String,
    timestamp: Timestamp,
    ordering: Option<String>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("causal-clock-engine: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let stdin = io::stdin();
    let mut clocks: HashMap<u64, HybridClock> = HashMap::new();
    let mut event_timestamps: HashMap<String, Timestamp> = HashMap::new();
    for (line_number, line) in stdin.lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let input: InputEvent = serde_json::from_str(&line)
            .map_err(|error| format!("line {}: {error}", line_number + 1))?;
        let physical_ms = input.physical_ms;
        let event_clock = Arc::new(std::sync::atomic::AtomicU64::new(physical_ms));
        let source_clock = event_clock.clone();
        let clock = clocks.entry(input.node).or_insert_with(|| {
            HybridClock::with_source(
                input.node,
                Arc::new(move || source_clock.load(std::sync::atomic::Ordering::Relaxed)),
            )
        });
        event_clock.store(physical_ms, std::sync::atomic::Ordering::Relaxed);
        let timestamp = match input.observes {
            Some(remote) => clock.observe(remote)?,
            None => clock.tick()?,
        };
        let ordering = match input
            .depends_on
            .as_ref()
            .and_then(|event| event_timestamps.get(event))
        {
            Some(parent) if *parent < timestamp => "causal",
            Some(_) => "invalid-dependency",
            None if input.depends_on.is_some() => "unknown-dependency",
            None => "concurrent",
        }
        .to_owned();
        event_timestamps.insert(input.event.clone(), timestamp);
        let output = OutputEvent {
            node: input.node,
            event: input.event,
            timestamp,
            ordering: Some(ordering),
        };
        println!("{}", serde_json::to_string(&output)?);
    }
    Ok(())
}
