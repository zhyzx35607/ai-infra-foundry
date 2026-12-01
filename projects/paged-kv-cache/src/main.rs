use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use paged_kv_cache::{AllocError, Allocator};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, BufRead},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Paged KV-cache allocation simulator")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Run {
        trace: PathBuf,
        #[arg(long, default_value_t = 128)]
        capacity_blocks: usize,
        #[arg(long, default_value_t = 16)]
        block_tokens: usize,
    },
    Benchmark {
        trace: PathBuf,
        #[arg(long, default_value_t = 16)]
        block_tokens: usize,
    },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Event {
    Start {
        id: String,
    },
    Grow {
        id: String,
        tokens: usize,
    },
    Share {
        source: String,
        id: String,
        prefix_tokens: usize,
    },
    Release {
        id: String,
    },
}

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
struct Metrics {
    events: usize,
    allocated_tokens: usize,
    reserved_tokens: usize,
    internal_waste_tokens: usize,
    peak_occupancy_blocks: usize,
    admission_failures: usize,
    admitted_growths: usize,
    reused_blocks: usize,
    allocated_blocks: usize,
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Run {
            trace,
            capacity_blocks,
            block_tokens,
        } => {
            let (metrics, _) = simulate(&trace, capacity_blocks, block_tokens)?;
            println!("{}", serde_json::to_string_pretty(&metrics)?);
        }
        Command::Benchmark {
            trace,
            block_tokens,
        } => {
            let events = load(&trace)?;
            let capacity = events
                .iter()
                .filter_map(|e| match e {
                    Event::Grow { tokens, .. } => Some(tokens.div_ceil(block_tokens)),
                    Event::Share { prefix_tokens, .. } => {
                        Some(prefix_tokens.div_ceil(block_tokens))
                    }
                    _ => None,
                })
                .sum::<usize>();
            let (paged, _) = simulate_events(&events, capacity, block_tokens);
            let contiguous = contiguous_metrics(&events, block_tokens);
            println!(
                "{}",
                serde_json::to_string_pretty(&Benchmark { paged, contiguous })?
            );
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct Benchmark {
    paged: Metrics,
    contiguous: Metrics,
}

fn load(path: &PathBuf) -> Result<Vec<Event>> {
    let file = fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    io::BufReader::new(file)
        .lines()
        .enumerate()
        .map(|(line, row)| {
            let row = row.with_context(|| format!("reading line {}", line + 1))?;
            serde_json::from_str(&row).with_context(|| format!("parsing line {}", line + 1))
        })
        .collect()
}

fn simulate(path: &PathBuf, capacity: usize, block_tokens: usize) -> Result<(Metrics, Allocator)> {
    let events = load(path)?;
    Ok(simulate_events(&events, capacity, block_tokens))
}

fn simulate_events(events: &[Event], capacity: usize, block_tokens: usize) -> (Metrics, Allocator) {
    let mut allocator = Allocator::new(capacity, block_tokens);
    let mut metrics = Metrics::default();
    let mut ever_allocated = 0;
    for event in events {
        metrics.events += 1;
        let before = allocator.used_blocks();
        let result = match event {
            Event::Start { id } => allocator.create_sequence(id.clone()),
            Event::Grow { id, tokens } => allocator.grow(id, *tokens),
            Event::Share {
                source,
                id,
                prefix_tokens,
            } => allocator.share_prefix(source, id.clone(), *prefix_tokens),
            Event::Release { id } => allocator.release(id),
        };
        if matches!(event, Event::Grow { .. }) {
            if result.is_ok() {
                metrics.admitted_growths += 1;
            } else if matches!(result, Err(AllocError::CapacityExceeded { .. })) {
                metrics.admission_failures += 1;
            }
        }
        if result.is_ok() {
            let after = allocator.used_blocks();
            let allocated = after.saturating_sub(before);
            metrics.allocated_blocks += allocated;
            metrics.reused_blocks += (0..allocated)
                .filter(|offset| before + offset >= ever_allocated)
                .count();
            ever_allocated += allocated;
        }
        metrics.peak_occupancy_blocks = metrics.peak_occupancy_blocks.max(allocator.used_blocks());
    }
    metrics.allocated_tokens = allocator.allocated_tokens();
    metrics.reserved_tokens = allocator.reserved_tokens();
    metrics.internal_waste_tokens = allocator.internal_waste();
    (metrics, allocator)
}

fn contiguous_metrics(events: &[Event], block_tokens: usize) -> Metrics {
    let mut live = std::collections::BTreeMap::<String, usize>::new();
    let mut metrics = Metrics::default();
    let mut peak = 0;
    for event in events {
        metrics.events += 1;
        match event {
            Event::Start { id } => {
                live.insert(id.clone(), 0);
            }
            Event::Grow { id, tokens } => {
                if let Some(length) = live.get_mut(id) {
                    *length += tokens;
                }
            }
            Event::Share {
                source,
                id,
                prefix_tokens,
            } => {
                if live.contains_key(source) {
                    live.insert(id.clone(), *prefix_tokens);
                }
            }
            Event::Release { id } => {
                live.remove(id);
            }
        }
        let occupied = live.values().sum::<usize>();
        peak = peak.max(occupied);
    }
    metrics.allocated_tokens = live.values().sum();
    metrics.reserved_tokens = live
        .values()
        .map(|n| n.div_ceil(block_tokens) * block_tokens)
        .sum();
    metrics.internal_waste_tokens = metrics.reserved_tokens - metrics.allocated_tokens;
    metrics.peak_occupancy_blocks = peak.div_ceil(block_tokens);
    metrics.allocated_blocks = metrics.peak_occupancy_blocks;
    metrics
}
