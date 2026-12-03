use gpu_memory_pool_planner::{
    parse_trace, replay, Config, Event, Metrics, Strategy, Trace, MAX_ALLOCATION_BYTES, MAX_EVENTS,
    MAX_TRACE_BYTES,
};
use serde::Serialize;
use std::env;
use std::fs::File;
use std::io::{self, Read, Write};
use std::process;
use std::str::FromStr;

const MAX_CONFIG_BYTES: usize = 1024 * 1024;

#[derive(Serialize)]
struct Report {
    results: Vec<Metrics>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{}", usage());
            Ok(())
        }
        [flag, seed, count, max_size, capacity] if flag == "--generate" => {
            let parameters = parse_synthetic_args(seed, count, max_size, capacity)?;
            let trace = generate(parameters)?;
            let output = serde_json::to_vec_pretty(&trace).map_err(|error| error.to_string())?;
            if output.len() > MAX_TRACE_BYTES {
                return Err(format!(
                    "generated trace exceeds {MAX_TRACE_BYTES} byte limit when formatted"
                ));
            }
            write_json(&output)
        }
        [flag, seed, count, max_size, capacity] if flag == "--synthetic" => {
            let parameters = parse_synthetic_args(seed, count, max_size, capacity)?;
            let trace = generate(parameters)?;
            let config = Config {
                capacity_bytes: parameters.capacity,
                ..Config::default()
            };
            write_report(&trace, &config)
        }
        [path] if path == "-" => {
            let trace = read_trace(io::stdin().lock())?;
            write_report(&trace, &Config::default())
        }
        [path] => {
            let trace = read_trace_path(path)?;
            write_report(&trace, &Config::default())
        }
        [path, config_path] => {
            let trace = read_trace_path(path)?;
            let config_bytes = read_limited(
                File::open(config_path).map_err(|error| error.to_string())?,
                MAX_CONFIG_BYTES,
                "configuration",
            )?;
            let config: Config = serde_json::from_slice(&config_bytes)
                .map_err(|error| format!("invalid configuration JSON: {error}"))?;
            write_report(&trace, &config)
        }
        _ => Err(usage()),
    }
}

fn usage() -> String {
    format!(
        "usage: gpu-memory-pool-planner TRACE.json [CONFIG.json] | - [CONFIG.json] | \
         --generate SEED EVENTS MAX_SIZE CAPACITY | \
         --synthetic SEED EVENTS MAX_SIZE CAPACITY\n\
         TRACE accepts at most {MAX_TRACE_BYTES} bytes and {MAX_EVENTS} events.\n\
         Synthetic MAX_SIZE and CAPACITY must be in 1..={MAX_ALLOCATION_BYTES}."
    )
}

fn write_report(trace: &Trace, config: &Config) -> Result<(), String> {
    let mut results = Vec::with_capacity(2);
    for strategy in [Strategy::BestFit, Strategy::SizeClass] {
        let mut selected = config.clone();
        selected.strategy = strategy;
        results.push(replay(trace, &selected).map_err(|error| error.to_string())?);
    }
    let output =
        serde_json::to_vec_pretty(&Report { results }).map_err(|error| error.to_string())?;
    write_json(&output)
}

fn write_json(output: &[u8]) -> Result<(), String> {
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(output)
        .map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())
}

fn read_trace<R: Read>(reader: R) -> Result<Trace, String> {
    let bytes = read_limited(reader, MAX_TRACE_BYTES, "trace")?;
    parse_trace(&bytes).map_err(|error| error.to_string())
}

fn read_trace_path(path: &str) -> Result<Trace, String> {
    if path == "-" {
        read_trace(io::stdin().lock())
    } else {
        read_trace(File::open(path).map_err(|error| error.to_string())?)
    }
}

fn read_limited<R: Read>(reader: R, limit: usize, label: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let read_limit = u64::try_from(limit)
        .map_err(|_| format!("{label} size limit is unsupported"))?
        .saturating_add(1);
    reader
        .take(read_limit)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > limit {
        return Err(format!("{label} exceeds {limit} byte limit"));
    }
    Ok(bytes)
}

#[derive(Clone, Copy)]
struct SyntheticArgs {
    seed: u64,
    event_count: usize,
    max_size: u64,
    capacity: u64,
}

fn parse_synthetic_args(
    seed: &str,
    event_count: &str,
    max_size: &str,
    capacity: &str,
) -> Result<SyntheticArgs, String> {
    let seed = parse_arg(seed, "SEED")?;
    let event_count: usize = parse_arg(event_count, "EVENTS")?;
    let max_size: u64 = parse_arg(max_size, "MAX_SIZE")?;
    let capacity: u64 = parse_arg(capacity, "CAPACITY")?;

    if event_count > MAX_EVENTS {
        return Err(format!("EVENTS exceeds {MAX_EVENTS} event limit"));
    }
    if max_size == 0 || max_size > MAX_ALLOCATION_BYTES {
        return Err(format!("MAX_SIZE must be in 1..={MAX_ALLOCATION_BYTES}"));
    }
    if capacity == 0 || capacity > MAX_ALLOCATION_BYTES {
        return Err(format!("CAPACITY must be in 1..={MAX_ALLOCATION_BYTES}"));
    }

    Ok(SyntheticArgs {
        seed,
        event_count,
        max_size,
        capacity,
    })
}

fn parse_arg<T>(value: &str, name: &str) -> Result<T, String>
where
    T: FromStr,
    T::Err: std::fmt::Display,
{
    value
        .parse()
        .map_err(|error| format!("invalid {name} value {value:?}: {error}"))
}

fn generate(args: SyntheticArgs) -> Result<Trace, String> {
    let mut state = args.seed.max(1);
    let mut events = Vec::with_capacity(args.event_count);
    let mut live = Vec::new();
    let mut next_id = 0_u64;

    for _ in 0..args.event_count {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;

        if !live.is_empty() && state.is_multiple_of(4) {
            let slot = ((state >> 32) % live.len() as u64) as usize;
            let id = live.swap_remove(slot);
            events.push(Event::Free {
                id,
                stream: Some(format!("stream-{}", (state >> 8) % 4)),
            });
        } else {
            next_id += 1;
            let size = (state % args.max_size).saturating_add(1);
            events.push(Event::Allocate {
                id: next_id,
                size: size.min(args.capacity),
                stream: Some(format!("stream-{}", (state >> 8) % 4)),
            });
            live.push(next_id);
        }

        if events.len().saturating_add(live.len()) > MAX_EVENTS {
            return Err(format!("generated trace exceeds {MAX_EVENTS} event limit"));
        }
    }

    for id in live {
        if events.len() == MAX_EVENTS {
            return Err(format!("generated trace exceeds {MAX_EVENTS} event limit"));
        }
        events.push(Event::Free { id, stream: None });
    }

    let trace = Trace { events };
    let encoded = serde_json::to_vec(&trace).map_err(|error| error.to_string())?;
    if encoded.len() > MAX_TRACE_BYTES {
        return Err(format!(
            "generated trace exceeds {MAX_TRACE_BYTES} byte limit"
        ));
    }
    parse_trace(&encoded).map_err(|error| error.to_string())
}
