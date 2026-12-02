use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::error::Error;
use std::io::{BufRead, Read};

pub const MAX_LINE_BYTES: usize = 1_048_576;
pub const MAX_TRACE_ROWS: usize = 1_000_000;
pub const MAX_KEYS: usize = 250_000;
pub const MAX_PARTITIONS: u32 = 100_000;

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
    pub moved_events: u64,
    pub moved_event_fraction: f64,
    pub uncertainty: Uncertainty,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Uncertainty {
    pub sampled: bool,
    pub sample_rate: Option<f64>,
    pub unseen_key_risk: f64,
    pub caveat: String,
}

pub fn read_jsonl<R: BufRead>(reader: R, limit: usize) -> Result<Vec<TraceRow>, Box<dyn Error>> {
    let mut rows = Vec::new();
    let mut reader = reader;
    let mut bytes = Vec::new();
    let mut line_no = 0;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() && bytes.is_empty() {
            break;
        }
        let take = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |i| i + 1);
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
    reader.take((max_bytes as u64) + 1).read_to_end(&mut data)?;
    if data.len() > max_bytes {
        return Err("topology exceeds byte limit".into());
    }
    let rows: Vec<TopologyRow> = serde_json::from_slice(&data)?;
    if rows.len() > MAX_KEYS {
        return Err("topology key limit exceeded".into());
    }
    let mut result = BTreeMap::new();
    for row in rows {
        validate_key(&row.key)?;
        if result.insert(row.key, row.partition).is_some() {
            return Err("duplicate key in topology".into());
        }
    }
    Ok(result)
}

fn validate_key(key: &str) -> Result<(), Box<dyn Error>> {
    if key.is_empty() || key.len() > 4096 {
        return Err("key must contain 1..=4096 UTF-8 bytes".into());
    }
    Ok(())
}

pub fn fnv1a(key: &str) -> u64 {
    key.as_bytes()
        .iter()
        .fold(0xcbf29ce484222325u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        })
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
                out.insert(key.clone(), (fnv1a(key) % u64::from(partitions)) as u32);
            }
        }
        Strategy::Greedy => {
            let mut loads = vec![0u64; partitions as usize];
            let mut ordered: Vec<_> = keys.iter().collect();
            ordered.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
            for (key, weight) in ordered {
                let partition = loads
                    .iter()
                    .enumerate()
                    .min_by_key(|(i, load)| (**load, *i))
                    .map(|(i, _)| i)
                    .unwrap();
                loads[partition] = loads[partition].saturating_add(*weight);
                out.insert(key.clone(), partition as u32);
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
    if counts.is_empty() || counts.iter().any(|n| *n == 0 || *n > MAX_PARTITIONS) {
        return Err("partition counts must be in 1..=100000".into());
    }
    if strategies.is_empty() {
        return Err("at least one strategy is required".into());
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
    let mut result = Vec::new();
    for &n in counts {
        for &strategy in strategies {
            let assignments = assign(&keys, n, strategy);
            let mut loads = vec![0u64; n as usize];
            for (key, weight) in &keys {
                loads[assignments[key] as usize] =
                    loads[assignments[key] as usize].saturating_add(*weight);
            }
            let mean = total as f64 / f64::from(n);
            let max = *loads.iter().max().unwrap_or(&0);
            let mut sorted = loads.clone();
            sorted.sort_unstable();
            let p95 = sorted[((sorted.len() - 1) * 95) / 100];
            let moved = current
                .map(|old| {
                    keys.iter()
                        .filter(|(key, _)| old.get(*key).is_some_and(|p| *p != assignments[*key]))
                        .map(|(_, w)| *w)
                        .sum()
                })
                .unwrap_or(0);
            let sampled = sample_rate.is_some_and(|r| r < 1.0);
            result.push(Distribution { partitions:n, strategy, total_events:total, observed_keys:keys.len(), mean_events:mean, max_events:max,
            skew_ratio:if mean == 0.0 {0.0} else {max as f64 / mean}, p95_over_mean:if mean == 0.0 {0.0} else {p95 as f64 / mean},
            gini:gini(loads.clone()), hot_partition_risk:if mean == 0.0 {0.0} else {(max as f64 / mean - 1.0).max(0.0)}, projected_loads:loads,
            moved_events:moved, moved_event_fraction:if total == 0 {0.0} else {moved as f64 / total as f64},
            uncertainty:Uncertainty {sampled, sample_rate, unseen_key_risk:sample_rate.map(|r|1.0-r).unwrap_or(0.0), caveat:if sampled {"sampled keys are scaled only by observed relative frequency; unseen-key placement is unknown".into()} else {"exact for supplied trace; future key-frequency drift is not modeled".into()} } });
        }
    }
    result.sort_by(|a, b| {
        a.hot_partition_risk
            .total_cmp(&b.hot_partition_risk)
            .then_with(|| a.moved_event_fraction.total_cmp(&b.moved_event_fraction))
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
    fn fixture(zipf: bool) -> Vec<TraceRow> {
        (0..128)
            .map(|i| TraceRow {
                key: format!("key-{i:03}"),
                count: if zipf { (128 / (i + 1)) as u64 } else { 10 },
            })
            .collect()
    }
    #[test]
    fn skew_and_count_ordering_and_hash_stability() {
        let uniform = evaluate(&fixture(false), None, &[8, 16], &[Strategy::Hash], None).unwrap();
        let zipf = evaluate(&fixture(true), None, &[8, 16], &[Strategy::Hash], None).unwrap();
        let uniform8 = uniform.iter().find(|x| x.partitions == 8).unwrap();
        let zipf8 = zipf.iter().find(|x| x.partitions == 8).unwrap();
        assert!(zipf8.gini > uniform8.gini);
        assert_eq!(uniform8.total_events, 1280);
        assert_eq!(fnv1a("stable"), fnv1a("stable"));
        assert_eq!(
            evaluate(&fixture(true), None, &[8, 16], &[Strategy::Hash], None).unwrap(),
            zipf
        );
    }
    #[test]
    fn greedy_reduces_skew_and_reports_movement_and_sampling() {
        let rows = fixture(true);
        let hash = evaluate(&rows, None, &[8], &[Strategy::Hash], Some(0.5)).unwrap();
        let greedy = evaluate(&rows, None, &[8], &[Strategy::Greedy], Some(0.5)).unwrap();
        assert!(greedy[0].gini < hash[0].gini);
        assert!(greedy[0].uncertainty.sampled);
        let old =
            parse_current_topology("[{\"key\":\"key-000\",\"partition\":0}]", 1024, 8).unwrap();
        let plan = evaluate(&rows, Some(&old), &[8], &[Strategy::Hash], None).unwrap();
        assert!(plan[0].moved_events > 0);
    }
    #[test]
    fn rejects_malformed_and_bounded_inputs() {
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
        assert!(evaluate(&fixture(false), None, &[0], &[Strategy::Hash], None).is_err());
    }
}
