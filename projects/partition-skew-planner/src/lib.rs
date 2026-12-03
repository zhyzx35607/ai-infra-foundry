use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::error::Error;
use std::io::{BufRead, Read};

pub const MAX_LINE_BYTES: usize = 1_048_576;
pub const MAX_TRACE_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_TRACE_ROWS: usize = 1_000_000;
pub const MAX_KEYS: usize = 250_000;
pub const MAX_PARTITIONS: u32 = 100_000;
pub const MAX_TOPOLOGY_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_PLAN_CANDIDATES: usize = 256;
pub const MAX_PROJECTED_PARTITIONS: usize = 2_000_000;
pub const MAX_PLAN_KEY_ASSIGNMENTS: usize = 10_000_000;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Hash,
    Greedy,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TraceRow {
    pub key: String,
    pub count: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TopologyRow {
    pub key: String,
    pub partition: u32,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Distribution {
    pub partitions: u32,
    pub strategy: Strategy,
    pub total_events: u64,
    pub observed_keys: usize,
    pub mean_events: f64,
    pub max_events: u64,
    pub skew_ratio: f64,
    pub p95_over_mean: f64,
    pub gini: f64,
    pub hot_partition_risk: f64,
    pub projected_loads: Vec<u64>,
    pub moved_events: Option<u64>,
    pub moved_event_fraction: Option<f64>,
    pub movement_coverage: Option<f64>,
    pub events_without_current_assignment: Option<u64>,
    pub uncertainty: Uncertainty,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Uncertainty {
    pub sampled: bool,
    pub sample_rate: Option<f64>,
    pub unobserved_event_fraction: Option<f64>,
    pub caveat: String,
}

pub fn read_jsonl<R: BufRead>(reader: R, limit: usize) -> Result<Vec<TraceRow>, Box<dyn Error>> {
    let mut rows = Vec::new();
    let mut reader = reader;
    let mut bytes = Vec::new();
    let mut line_no = 0;
    let mut total_bytes = 0usize;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() && bytes.is_empty() {
            break;
        }
        let take = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |i| i + 1);
        total_bytes = total_bytes
            .checked_add(take)
            .filter(|total| *total <= MAX_TRACE_BYTES)
            .ok_or("trace exceeds byte limit")?;
        if bytes.len().saturating_add(take) > MAX_LINE_BYTES + 1 {
            return Err(format!("line {} exceeds {} bytes", line_no + 1, MAX_LINE_BYTES).into());
        }
        let ended = available.get(take.saturating_sub(1)) == Some(&b'\n');
        bytes.extend_from_slice(&available[..take]);
        reader.consume(take);
        if !ended && !reader.fill_buf()?.is_empty() {
            continue;
        }
        line_no += 1;
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        if bytes.len() > MAX_LINE_BYTES {
            return Err(format!("line {} exceeds {} bytes", line_no, MAX_LINE_BYTES).into());
        }
        if bytes.is_empty() {
            continue;
        }
        if rows.len() >= limit.min(MAX_TRACE_ROWS) {
            return Err("trace row limit exceeded".into());
        }
        let row: TraceRow =
            serde_json::from_slice(&bytes).map_err(|e| format!("line {}: {e}", line_no))?;
        validate_key(&row.key)?;
        if row.count == 0 {
            return Err(format!("line {}: count must be positive", line_no).into());
        }
        rows.push(row);
        bytes.clear();
    }
    Ok(rows)
}

pub fn read_topology<R: Read>(
    reader: R,
    max_bytes: usize,
) -> Result<BTreeMap<String, u32>, Box<dyn Error>> {
    let mut data = Vec::new();
    let byte_limit = max_bytes.min(MAX_TOPOLOGY_BYTES);
    reader
        .take((byte_limit as u64) + 1)
        .read_to_end(&mut data)?;
    if data.len() > byte_limit {
        return Err("topology exceeds byte limit".into());
    }
    let mut result = BTreeMap::new();
    if data
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace())
        == Some(b'[')
    {
        let rows: Vec<TopologyRow> = serde_json::from_slice(&data)?;
        if rows.len() > MAX_KEYS {
            return Err("topology key limit exceeded".into());
        }
        for row in rows {
            insert_topology_row(&mut result, row)?;
        }
    } else {
        for (line_index, line) in data.split(|byte| *byte == b'\n').enumerate() {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.len() > MAX_LINE_BYTES {
                return Err(format!("topology line {} exceeds byte limit", line_index + 1).into());
            }
            if line.is_empty() {
                continue;
            }
            if result.len() >= MAX_KEYS {
                return Err("topology key limit exceeded".into());
            }
            let row: TopologyRow = serde_json::from_slice(line)
                .map_err(|error| format!("topology line {}: {error}", line_index + 1))?;
            insert_topology_row(&mut result, row)?;
        }
    }
    Ok(result)
}

fn insert_topology_row(
    topology: &mut BTreeMap<String, u32>,
    row: TopologyRow,
) -> Result<(), Box<dyn Error>> {
    validate_key(&row.key)?;
    if topology.insert(row.key, row.partition).is_some() {
        return Err("duplicate key in topology".into());
    }
    Ok(())
}

fn validate_key(key: &str) -> Result<(), Box<dyn Error>> {
    if key.is_empty() || key.len() > 4096 {
        return Err("key must contain 1..=4096 UTF-8 bytes".into());
    }
    Ok(())
}

pub fn kafka_murmur2(key: &str) -> u32 {
    const MULTIPLIER: u32 = 0x5bd1e995;
    const SEED: u32 = 0x9747b28c;

    let bytes = key.as_bytes();
    let mut hash = SEED ^ bytes.len() as u32;
    let mut index = 0;
    let mut remaining = bytes.len();

    while remaining >= 4 {
        let mut chunk = u32::from(bytes[index])
            | (u32::from(bytes[index + 1]) << 8)
            | (u32::from(bytes[index + 2]) << 16)
            | (u32::from(bytes[index + 3]) << 24);
        chunk = chunk.wrapping_mul(MULTIPLIER);
        chunk ^= chunk >> 24;
        chunk = chunk.wrapping_mul(MULTIPLIER);
        hash = hash.wrapping_mul(MULTIPLIER) ^ chunk;
        index += 4;
        remaining -= 4;
    }

    if remaining == 3 {
        hash ^= u32::from(bytes[index + 2]) << 16;
    }
    if remaining >= 2 {
        hash ^= u32::from(bytes[index + 1]) << 8;
    }
    if remaining >= 1 {
        hash ^= u32::from(bytes[index]);
        hash = hash.wrapping_mul(MULTIPLIER);
    }

    hash ^= hash >> 13;
    hash = hash.wrapping_mul(MULTIPLIER);
    hash ^ (hash >> 15)
}

fn assign(
    keys: &BTreeMap<String, u64>,
    partitions: u32,
    strategy: Strategy,
) -> BTreeMap<String, u32> {
    let mut out = BTreeMap::new();
    match strategy {
        Strategy::Hash => {
            for key in keys.keys() {
                let hash = kafka_murmur2(key) & 0x7fff_ffff;
                out.insert(key.clone(), hash % partitions);
            }
        }
        Strategy::Greedy => {
            let mut partition_loads = BinaryHeap::with_capacity(partitions as usize);
            for partition in 0..partitions {
                partition_loads.push(Reverse((0u64, partition)));
            }
            let mut ordered: Vec<_> = keys.iter().collect();
            ordered.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
            for (key, weight) in ordered {
                let Reverse((load, partition)) = partition_loads.pop().unwrap();
                let next_load = load + *weight;
                partition_loads.push(Reverse((next_load, partition)));
                out.insert(key.clone(), partition);
            }
        }
    }
    out
}

fn gini(mut values: Vec<u64>) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_unstable();
    let sum: u128 = values.iter().map(|v| u128::from(*v)).sum();
    if sum == 0 {
        return 0.0;
    }
    let n = values.len() as f64;
    let weighted: f64 = values
        .iter()
        .enumerate()
        .map(|(i, v)| (i as f64 + 1.0) * *v as f64)
        .sum();
    (2.0 * weighted / (n * sum as f64)) - (n + 1.0) / n
}

pub fn evaluate(
    rows: &[TraceRow],
    current: Option<&BTreeMap<String, u32>>,
    counts: &[u32],
    strategies: &[Strategy],
    sample_rate: Option<f64>,
) -> Result<Vec<Distribution>, Box<dyn Error>> {
    if rows.len() > MAX_TRACE_ROWS {
        return Err("trace row limit exceeded".into());
    }
    if rows.is_empty() {
        return Err("trace must contain at least one record".into());
    }
    if counts.is_empty() || counts.iter().any(|n| *n == 0 || *n > MAX_PARTITIONS) {
        return Err("partition counts must be in 1..=100000".into());
    }
    if strategies.is_empty() {
        return Err("at least one strategy is required".into());
    }
    if counts.iter().copied().collect::<BTreeSet<_>>().len() != counts.len() {
        return Err("partition counts must be unique".into());
    }
    if strategies.iter().copied().collect::<BTreeSet<_>>().len() != strategies.len() {
        return Err("strategies must be unique".into());
    }
    let candidate_count = counts
        .len()
        .checked_mul(strategies.len())
        .ok_or("plan candidate limit exceeded")?;
    let projected_partitions = counts
        .iter()
        .try_fold(0usize, |total, count| total.checked_add(*count as usize))
        .and_then(|total| total.checked_mul(strategies.len()))
        .ok_or("projected partition limit exceeded")?;
    if candidate_count > MAX_PLAN_CANDIDATES {
        return Err(format!("at most {MAX_PLAN_CANDIDATES} plan candidates are allowed").into());
    }
    if projected_partitions > MAX_PROJECTED_PARTITIONS {
        return Err(
            format!("projected load output exceeds {MAX_PROJECTED_PARTITIONS} partitions").into(),
        );
    }
    if let Some(rate) = sample_rate {
        if !rate.is_finite() || !(0.0 < rate && rate <= 1.0) {
            return Err("sample_rate must be in (0, 1]".into());
        }
    }
    let mut keys = BTreeMap::<String, u64>::new();
    for row in rows {
        validate_key(&row.key)?;
        if row.count == 0 {
            return Err("counts must be positive".into());
        }
        let value = keys.entry(row.key.clone()).or_default();
        *value = value.checked_add(row.count).ok_or("event count overflow")?;
        if keys.len() > MAX_KEYS {
            return Err("unique key limit exceeded".into());
        }
    }
    let total: u64 = keys
        .values()
        .try_fold(0u64, |a, b| a.checked_add(*b).ok_or("event count overflow"))?;
    let key_assignments = keys
        .len()
        .checked_mul(candidate_count)
        .ok_or("plan assignment work limit exceeded")?;
    if key_assignments > MAX_PLAN_KEY_ASSIGNMENTS {
        return Err(format!("plan exceeds {MAX_PLAN_KEY_ASSIGNMENTS} key assignments").into());
    }
    let (known_current_events, events_without_current_assignment) = current
        .map(|topology| {
            let known = keys.iter().try_fold(0u64, |total, (key, count)| {
                if topology.contains_key(key) {
                    total.checked_add(*count).ok_or("event count overflow")
                } else {
                    Ok(total)
                }
            })?;
            Ok::<_, Box<dyn Error>>((Some(known), Some(total - known)))
        })
        .transpose()?
        .unwrap_or((None, None));
    let movement_coverage = known_current_events.map(|known| known as f64 / total as f64);
    let mut result = Vec::new();
    for &n in counts {
        for &strategy in strategies {
            let assignments = assign(&keys, n, strategy);
            let mut loads = vec![0u64; n as usize];
            for (key, weight) in &keys {
                loads[assignments[key] as usize] += *weight;
            }
            let mean = total as f64 / f64::from(n);
            let max = *loads.iter().max().unwrap_or(&0);
            let mut sorted = loads.clone();
            sorted.sort_unstable();
            let p95 = sorted[((sorted.len() - 1) * 95) / 100];
            let moved = current.map(|old| {
                keys.iter()
                    .filter(|(key, _)| old.get(*key).is_some_and(|p| *p != assignments[*key]))
                    .map(|(_, weight)| *weight)
                    .sum()
            });
            let sampled = sample_rate.is_some_and(|r| r < 1.0);
            result.push(Distribution { partitions:n, strategy, total_events:total, observed_keys:keys.len(), mean_events:mean, max_events:max,
            skew_ratio:if mean == 0.0 {0.0} else {max as f64 / mean}, p95_over_mean:if mean == 0.0 {0.0} else {p95 as f64 / mean},
            gini:gini(loads.clone()), hot_partition_risk:if mean == 0.0 {0.0} else {(max as f64 / mean - 1.0).max(0.0)}, projected_loads:loads,
            moved_events:moved, moved_event_fraction:moved.map(|moved| moved as f64 / total as f64),
            movement_coverage, events_without_current_assignment,
            uncertainty:Uncertainty {sampled, sample_rate, unobserved_event_fraction:sample_rate.map(|rate|1.0-rate), caveat:if sampled {"sample_rate is treated as the fraction of events observed; unobserved keys and their frequencies are unknown".into()} else if sample_rate.is_some() {"the supplied trace is marked complete; future key-frequency drift is not modeled".into()} else {"sample completeness was not specified; projections assume the supplied trace is complete".into()} } });
        }
    }
    result.sort_by(|a, b| {
        a.hot_partition_risk
            .total_cmp(&b.hot_partition_risk)
            .then_with(|| {
                a.moved_event_fraction
                    .unwrap_or_default()
                    .total_cmp(&b.moved_event_fraction.unwrap_or_default())
            })
            .then_with(|| a.partitions.cmp(&b.partitions))
            .then_with(|| a.strategy.cmp(&b.strategy))
    });
    Ok(result)
}

pub fn parse_current_topology(
    json: &str,
    max_bytes: usize,
    partitions: u32,
) -> Result<BTreeMap<String, u32>, Box<dyn Error>> {
    if partitions == 0 || partitions > MAX_PARTITIONS {
        return Err("invalid partition count".into());
    }
    let topology = read_topology(json.as_bytes(), max_bytes)?;
    if topology.values().any(|p| *p >= partitions) {
        return Err("topology partition is out of range".into());
    }
    Ok(topology)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(jsonl: &str) -> Vec<TraceRow> {
        read_jsonl(jsonl.as_bytes(), MAX_TRACE_ROWS).unwrap()
    }

    #[test]
    fn fixture_skew_ordering_and_hash_assignments_are_stable() {
        let uniform_rows = fixture(include_str!("../fixtures/uniform.jsonl"));
        let zipf_rows = fixture(include_str!("../fixtures/zipf.jsonl"));
        let uniform = evaluate(&uniform_rows, None, &[8, 16], &[Strategy::Hash], None).unwrap();
        let zipf = evaluate(&zipf_rows, None, &[8, 16], &[Strategy::Hash], None).unwrap();
        let uniform8 = uniform.iter().find(|x| x.partitions == 8).unwrap();
        let zipf8 = zipf.iter().find(|x| x.partitions == 8).unwrap();
        assert!(zipf8.gini > uniform8.gini);
        assert_eq!(uniform8.total_events, 1280);
        assert_eq!(kafka_murmur2("kafka"), 0xd067_cf64);
        assert_eq!((kafka_murmur2("key-000") & 0x7fff_ffff) % 8, 7);
        assert_eq!(uniform8.projected_loads.iter().sum::<u64>(), 1280);
        let repeated = evaluate(&zipf_rows, None, &[8, 16], &[Strategy::Hash], None).unwrap();
        assert_eq!(
            serde_json::to_vec(&repeated).unwrap(),
            serde_json::to_vec(&zipf).unwrap()
        );
    }

    #[test]
    fn greedy_reduces_skew_and_reports_movement_and_sampling() {
        let rows = fixture(include_str!("../fixtures/zipf.jsonl"));
        let hash = evaluate(&rows, None, &[8], &[Strategy::Hash], Some(0.5)).unwrap();
        let greedy = evaluate(&rows, None, &[8], &[Strategy::Greedy], Some(0.5)).unwrap();
        assert!(greedy[0].gini < hash[0].gini);
        assert!(greedy[0].uncertainty.sampled);
        assert_eq!(greedy[0].uncertainty.unobserved_event_fraction, Some(0.5));
        let old =
            parse_current_topology("{\"key\":\"key-000\",\"partition\":0}\n", 1024, 8).unwrap();
        let plan = evaluate(&rows, Some(&old), &[8], &[Strategy::Hash], None).unwrap();
        assert!(plan[0].moved_events.unwrap() > 0);
        assert_eq!(plan[0].movement_coverage, Some(128.0 / 645.0));
        assert_eq!(plan[0].events_without_current_assignment, Some(517));
    }

    #[test]
    fn rejects_malformed_and_bounded_inputs() {
        assert!(read_jsonl(&b"not json\n"[..], 10).is_err());
        assert!(read_jsonl(&b"{\"key\":\"x\",\"count\":0}\n"[..], 10).is_err());
        assert!(read_jsonl(&b"{\"key\":\"x\",\"count\":1,\"extra\":true}\n"[..], 10).is_err());
        assert!(read_jsonl(
            &b"{\"key\":\"x\",\"count\":1}\n{\"key\":\"y\",\"count\":1}\n"[..],
            1
        )
        .is_err());
        let mut oversized = vec![b'a'; MAX_LINE_BYTES + 2];
        oversized.push(b'\n');
        assert!(read_jsonl(oversized.as_slice(), 10).is_err());
        assert!(read_topology(&b"[]"[..], 1).is_err());
        assert!(read_topology(
            &b"{\"key\":\"x\",\"partition\":0}\n{\"key\":\"x\",\"partition\":1}\n"[..],
            1024
        )
        .is_err());
        assert!(parse_current_topology("{\"key\":\"x\",\"partition\":8}\n", 1024, 8,).is_err());
        let rows = fixture(include_str!("../fixtures/uniform.jsonl"));
        assert!(evaluate(&rows, None, &[0], &[Strategy::Hash], None).is_err());
        assert!(evaluate(
            &rows,
            None,
            &(1..=257).collect::<Vec<_>>(),
            &[Strategy::Hash],
            None
        )
        .is_err());
        assert!(evaluate(
            &rows,
            None,
            &(99_745..=100_000).collect::<Vec<_>>(),
            &[Strategy::Hash],
            None,
        )
        .is_err());
        assert!(evaluate(&[], None, &[8], &[Strategy::Hash], None).is_err());
        assert!(evaluate(&rows, None, &[8], &[Strategy::Hash], Some(0.0)).is_err());
        let overflowing = [
            TraceRow {
                key: "same".into(),
                count: u64::MAX,
            },
            TraceRow {
                key: "same".into(),
                count: 1,
            },
        ];
        assert!(evaluate(&overflowing, None, &[8], &[Strategy::Hash], None).is_err());
    }
}
