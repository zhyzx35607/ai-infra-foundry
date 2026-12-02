use clap::{Parser, Subcommand};
use event_time_interval_join::{Event, IntervalJoin, JoinConfig, LatePolicy};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufRead},
    process,
};

#[derive(Parser)]
#[command(about = "Bounded event-time interval join and deterministic JSONL workload generator")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Run {
        #[arg(long, default_value_t = 10)]
        before: u64,
        #[arg(long, default_value_t = 10)]
        after: u64,
        #[arg(long, default_value_t = 1024)]
        max_events_per_key: usize,
        #[arg(long, value_enum, default_value_t = PolicyArg::Drop)]
        late_policy: PolicyArg,
    },
    Generate {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 100)]
        events: usize,
        #[arg(long, default_value_t = 8)]
        keys: usize,
    },
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum PolicyArg {
    Drop,
    Emit,
    Error,
}

impl From<PolicyArg> for LatePolicy {
    fn from(value: PolicyArg) -> Self {
        match value {
            PolicyArg::Drop => Self::Drop,
            PolicyArg::Emit => Self::Emit,
            PolicyArg::Error => Self::Error,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Row {
    side: String,
    timestamp: Option<i64>,
    watermark: Option<i64>,
    key: Option<String>,
    value: Option<serde_json::Value>,
}

fn emit<T: Serialize>(value: &T) {
    println!(
        "{}",
        serde_json::to_string(value).expect("serialize JSONL output")
    );
}

fn run_join(
    before: u64,
    after: u64,
    max_events_per_key: usize,
    late_policy: LatePolicy,
) -> Result<(), String> {
    let mut join = IntervalJoin::new(
        JoinConfig {
            before,
            after,
            max_events_per_key,
            late_policy,
        },
        |v: &serde_json::Value| v["key"].as_str().unwrap_or_default().to_owned(),
        |v: &serde_json::Value| v["key"].as_str().unwrap_or_default().to_owned(),
    )?;
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let row: Row =
            serde_json::from_str(&line).map_err(|e| format!("invalid JSONL row: {e}"))?;
        if let Some(watermark) = row.watermark {
            match row.side.as_str() {
                "left" => join.advance_left_watermark(watermark)?,
                "right" => join.advance_right_watermark(watermark)?,
                _ => return Err("watermark side must be left or right".into()),
            }
            continue;
        }
        let event = Event {
            timestamp: row.timestamp.ok_or("event row needs timestamp")?,
            value: serde_json::json!({"key":row.key.ok_or("event row needs key")?,"value":row.value.unwrap_or(serde_json::Value::Null)}),
        };
        let result = match row.side.as_str() {
            "left" => join.push_left(event)?,
            "right" => join.push_right(event)?,
            _ => return Err("event side must be left or right".into()),
        };
        for matched in result.matches {
            emit(&serde_json::json!({"type":"match","match":matched}));
        }
        emit(&serde_json::json!({"type":"event","side":row.side,"late":result.late}));
    }
    emit(
        &serde_json::json!({"type":"report","metrics":join.metrics(),"retained":join.retained_events()}),
    );
    Ok(())
}

fn generate(seed: u64, events: usize, keys: usize) -> Result<(), String> {
    if keys == 0 {
        return Err("keys must be greater than zero".into());
    }
    let mut state = seed;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state
    };
    for i in 0..events {
        let side = if next() & 1 == 0 { "left" } else { "right" };
        let key = format!("k{}", (next() >> 32) as usize % keys);
        let timestamp = (i as i64 / 2) + ((next() % 7) as i64 - 3);
        emit(
            &serde_json::json!({"side":side,"timestamp":timestamp,"key":key,"value":{"id":i,"seed":seed}}),
        );
        if i % 20 == 19 {
            let watermark = i as i64 / 2;
            emit(&serde_json::json!({"side":"left","watermark":watermark}));
            emit(&serde_json::json!({"side":"right","watermark":watermark}));
        }
    }
    let final_watermark = events as i64 + 100;
    emit(&serde_json::json!({"side":"left","watermark":final_watermark}));
    emit(&serde_json::json!({"side":"right","watermark":final_watermark}));
    Ok(())
}

fn run() -> Result<(), String> {
    match Args::parse().command {
        Command::Run {
            before,
            after,
            max_events_per_key,
            late_policy,
        } => run_join(before, after, max_events_per_key, late_policy.into()),
        Command::Generate { seed, events, keys } => generate(seed, events, keys),
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(1);
    }
}
