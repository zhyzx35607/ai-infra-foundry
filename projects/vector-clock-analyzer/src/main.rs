use serde::Deserialize;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use vector_clock_analyzer::{analyze, Event, VectorClock, DEFAULT_MAX_NODES};

#[derive(Serialize)]
struct Output<'a> {
    analysis: &'a vector_clock_analyzer::Analysis,
}

#[derive(Clone, Copy)]
struct Limits {
    events: usize,
    nodes: usize,
    bytes: usize,
}

#[derive(Deserialize)]
struct InputEvent {
    id: String,
    node: String,
    clock: BTreeMap<String, u64>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("vector-clock-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let limits = parse_limits()?;
    let mut input = Vec::new();
    io::stdin()
        .take(limits.bytes.saturating_add(1) as u64)
        .read_to_end(&mut input)?;
    if input.len() > limits.bytes {
        return Err(format!("input exceeds byte limit {}", limits.bytes).into());
    }

    let text = std::str::from_utf8(&input)?;
    let mut events = Vec::new();
    let mut ids = BTreeSet::new();
    let mut nodes = BTreeSet::new();
    for (line_number, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if events.len() >= limits.events {
            return Err(format!("event limit {} exceeded", limits.events).into());
        }
        let input_event: InputEvent = serde_json::from_str(line)
            .map_err(|error| format!("line {}: {error}", line_number + 1))?;
        if input_event.id.is_empty() {
            return Err(format!("line {}: event id must not be empty", line_number + 1).into());
        }
        if input_event.node.is_empty() || input_event.node.chars().any(char::is_control) {
            return Err(format!("line {}: invalid event node", line_number + 1).into());
        }
        if !ids.insert(input_event.id.clone()) {
            return Err(format!(
                "line {}: duplicate event id {:?}",
                line_number + 1,
                input_event.id
            )
            .into());
        }
        nodes.insert(input_event.node.clone());
        nodes.extend(input_event.clock.keys().cloned());
        if nodes.len() > limits.nodes {
            return Err(format!("node limit {} exceeded", limits.nodes).into());
        }
        let clock = VectorClock::new(input_event.clock, limits.nodes)
            .map_err(|error| format!("line {}: {error}", line_number + 1))?;
        events.push(Event {
            id: input_event.id,
            node: input_event.node,
            clock,
        });
    }

    let result = analyze(&events);
    let output = Output { analysis: &result };
    println!("{}", serde_json::to_string(&output)?);
    Ok(())
}

fn parse_limits() -> Result<Limits, Box<dyn std::error::Error>> {
    let mut limits = Limits {
        events: 100_000,
        nodes: DEFAULT_MAX_NODES,
        bytes: 64 * 1024 * 1024,
    };
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        let raw = arguments
            .next()
            .ok_or_else(|| format!("missing value for {argument}"))?;
        let value: usize = raw
            .parse()
            .map_err(|_| format!("invalid value for {argument}: {raw}"))?;
        if value == 0 {
            return Err(format!("{argument} must be greater than zero").into());
        }
        match argument.as_str() {
            "--max-events" => limits.events = value,
            "--max-nodes" => limits.nodes = value,
            "--max-bytes" => limits.bytes = value,
            _ => return Err(format!("unknown argument {argument:?}").into()),
        }
    }
    Ok(limits)
}
