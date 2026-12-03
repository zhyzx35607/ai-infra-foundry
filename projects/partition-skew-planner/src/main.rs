use partition_skew_planner::{
    evaluate, parse_current_topology, read_jsonl, read_topology, Distribution, Strategy,
    MAX_LINE_BYTES, MAX_TOPOLOGY_BYTES,
};
use serde::Deserialize;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Cursor, Write};
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    #[serde(default)]
    trace: Option<String>,
    #[serde(default)]
    trace_file: Option<PathBuf>,
    #[serde(default)]
    topology: Option<String>,
    #[serde(default)]
    topology_file: Option<PathBuf>,
    current_partitions: Option<u32>,
    partition_counts: Vec<u32>,
    #[serde(default)]
    strategies: Vec<Strategy>,
    #[serde(default)]
    sample_rate: Option<f64>,
}

fn run(input: &str) -> Result<Vec<Distribution>, Box<dyn std::error::Error>> {
    let scenario: Scenario = serde_json::from_str(input)?;
    let rows = match (scenario.trace.as_deref(), scenario.trace_file.as_ref()) {
        (Some(data), None) => read_jsonl(Cursor::new(data.as_bytes()), 1_000_000)?,
        (None, Some(path)) => read_jsonl(BufReader::new(File::open(path)?), 1_000_000)?,
        (Some(_), Some(_)) => return Err("provide only one of trace and trace_file".into()),
        (None, None) => return Err("one of trace or trace_file is required".into()),
    };
    let topology = match (
        scenario.topology_file,
        scenario.topology,
        scenario.current_partitions,
    ) {
        (Some(path), None, Some(count)) => {
            let topology = read_topology(BufReader::new(File::open(path)?), MAX_TOPOLOGY_BYTES)?;
            if count == 0 || count > partition_skew_planner::MAX_PARTITIONS {
                return Err("invalid partition count".into());
            }
            if topology.values().any(|partition| *partition >= count) {
                return Err("topology partition is out of range".into());
            }
            Some(topology)
        }
        (None, Some(data), Some(count)) => {
            Some(parse_current_topology(&data, MAX_TOPOLOGY_BYTES, count)?)
        }
        (None, None, None) => None,
        (Some(_), Some(_), _) => {
            return Err("provide only one of topology and topology_file".into())
        }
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

fn read_bounded_line<R: BufRead>(reader: &mut R, line: &mut Vec<u8>) -> io::Result<bool> {
    line.clear();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if line.len() > MAX_LINE_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "scenario line exceeds byte limit",
                ));
            }
            return Ok(!line.is_empty());
        }

        let take = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        if line.len().saturating_add(take) > MAX_LINE_BYTES + 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "scenario line exceeds byte limit",
            ));
        }
        let ended = available.get(take - 1) == Some(&b'\n');
        line.extend_from_slice(&available[..take]);
        reader.consume(take);

        if ended {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.len() > MAX_LINE_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "scenario line exceeds byte limit",
                ));
            }
            return Ok(true);
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    let mut line = Vec::new();
    let mut line_no = 0;
    while read_bounded_line(&mut input, &mut line)? {
        line_no += 1;
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let input = std::str::from_utf8(&line)
            .map_err(|error| format!("scenario line {line_no}: {error}"))?;
        let plans = run(input).map_err(|e| format!("scenario line {line_no}: {e}"))?;
        writeln!(stdout, "{}", serde_json::to_string(&plans)?)?;
    }
    Ok(())
}
