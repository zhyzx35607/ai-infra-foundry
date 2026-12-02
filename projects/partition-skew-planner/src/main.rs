use partition_skew_planner::{
    evaluate, parse_current_topology, read_jsonl, Distribution, Strategy, MAX_LINE_BYTES,
};
use serde::Deserialize;
use std::io::{self, BufRead, Write};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    trace: String,
    #[serde(default)]
    topology: Option<String>,
    current_partitions: Option<u32>,
    partition_counts: Vec<u32>,
    #[serde(default)]
    strategies: Vec<Strategy>,
    #[serde(default)]
    sample_rate: Option<f64>,
}

fn run(input: &str) -> Result<Vec<Distribution>, Box<dyn std::error::Error>> {
    let scenario: Scenario = serde_json::from_str(input)?;
    if scenario.trace.len() > 64 * 1024 * 1024 {
        return Err("embedded trace exceeds 64 MiB".into());
    }
    let rows = read_jsonl(std::io::Cursor::new(scenario.trace.as_bytes()), 1_000_000)?;
    let topology = match (&scenario.topology, scenario.current_partitions) {
        (Some(data), Some(count)) => Some(parse_current_topology(data, 16 * 1024 * 1024, count)?),
        (None, None) => None,
        _ => return Err("topology and current_partitions must be supplied together".into()),
    };
    let strategies = if scenario.strategies.is_empty() {
        vec![Strategy::Hash, Strategy::Greedy]
    } else {
        scenario.strategies
    };
    evaluate(
        &rows,
        topology.as_ref(),
        &scenario.partition_counts,
        &strategies,
        scenario.sample_rate,
    )
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let stdin = io::stdin();
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    for (line_no, line) in stdin.lock().lines().enumerate() {
        let line = line?;
        if line.len() > MAX_LINE_BYTES {
            return Err(format!("scenario line {} exceeds limit", line_no + 1).into());
        }
        if line.trim().is_empty() {
            continue;
        }
        let plans = run(&line).map_err(|e| format!("scenario line {}: {e}", line_no + 1))?;
        writeln!(stdout, "{}", serde_json::to_string(&plans)?)?;
    }
    Ok(())
}
