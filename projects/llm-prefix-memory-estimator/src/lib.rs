use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::BufRead;

#[derive(Clone, Debug, Deserialize)]
pub struct Request {
    pub tokens: Vec<u32>,
    #[serde(default = "one")]
    pub weight: u64,
    #[serde(default)]
    pub segment: String,
}

const fn one() -> u64 { 1 }

pub fn parse_jsonl<R: BufRead>(reader: R, max_line_bytes: usize, max_requests: usize, max_tokens: usize) -> Result<Vec<Request>, String> {
    let mut requests = Vec::new();
    for (line_index, line) in reader.lines().enumerate() {
        let line = line.map_err(|error| format!("line {}: {error}", line_index + 1))?;
        if line.len() > max_line_bytes { return Err(format!("line {} exceeds {max_line_bytes} bytes", line_index + 1)); }
        if line.trim().is_empty() { continue; }
        if requests.len() >= max_requests { return Err(format!("request count exceeds {max_requests}")); }
        let request: Request = serde_json::from_str(&line).map_err(|error| format!("line {}: {error}", line_index + 1))?;
        if request.weight == 0 { return Err(format!("line {}: weight must be positive", line_index + 1)); }
        if request.tokens.len() > max_tokens { return Err(format!("line {}: token count exceeds {max_tokens}", line_index + 1)); }
        requests.push(request);
    }
    Ok(requests)
}

#[derive(Clone, Debug)]
pub struct Config { pub bytes_per_token: u64, pub layers: u64, pub low_reuse_threshold: f64 }

#[derive(Debug)]
pub struct Report { pub requests: usize, pub weighted_tokens: u128, pub unique_trie_nodes: usize, pub shared_nodes: usize, pub unshared_bytes: u128, pub shared_bytes: u128, pub savings_bytes: u128, pub top_prefixes: Vec<(Vec<u32>, u64, u64)>, pub low_reuse_segments: Vec<(String, f64)> }

pub fn estimate(requests: &[Request], config: &Config) -> Result<Report, String> {
    if !config.low_reuse_threshold.is_finite() || config.low_reuse_threshold < 0.0 { return Err("low reuse threshold must be finite and non-negative".into()); }
    let mut trie: BTreeMap<Vec<u32>, u64> = BTreeMap::new();
    let mut segment_counts: BTreeMap<String, (u128, u128)> = BTreeMap::new();
    let mut weighted_tokens = 0u128;
    for request in requests {
        let weight = u128::from(request.weight);
        weighted_tokens = weighted_tokens.checked_add((request.tokens.len() as u128).checked_mul(weight).ok_or("weighted token count overflow")?).ok_or("weighted token count overflow")?;
        let entry = segment_counts.entry(request.segment.clone()).or_default();
        entry.0 += request.tokens.len() as u128 * weight;
        entry.1 += weight;
        for end in 1..=request.tokens.len() {
            let prefix = request.tokens[..end].to_vec();
            let count = trie.entry(prefix).or_default();
            *count = count.checked_add(request.weight).ok_or("prefix weight overflow")?;
        }
    }
    let node_count = trie.len();
    let shared_nodes = trie.values().filter(|&&count| count > 1).count();
    let unit = u128::from(config.bytes_per_token).checked_mul(u128::from(config.layers)).ok_or("memory cost overflow")?;
    let unshared_bytes = weighted_tokens.checked_mul(unit).ok_or("memory estimate overflow")?;
    let shared_bytes = (node_count as u128).checked_mul(unit).ok_or("memory estimate overflow")?;
    let savings_bytes = unshared_bytes.saturating_sub(shared_bytes);
    let mut top_prefixes: Vec<_> = trie.iter().filter(|(_, count)| **count > 1).map(|(prefix, count)| (prefix.clone(), *count, (prefix.len() as u64).saturating_mul(count - 1))).collect();
    top_prefixes.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    top_prefixes.truncate(10);
    let low_reuse_segments = segment_counts.into_iter().filter_map(|(segment, (tokens, weight))| {
        let unique = requests.iter().filter(|request| request.segment == segment).map(|request| request.tokens.as_slice()).collect::<std::collections::BTreeSet<_>>().len();
        let reuse = if tokens == 0 { 0.0 } else { 1.0 - unique as f64 / weight as f64 };
        (reuse <= config.low_reuse_threshold).then_some((segment, reuse))
    }).collect();
    Ok(Report { requests: requests.len(), weighted_tokens, unique_trie_nodes: node_count, shared_nodes, unshared_bytes, shared_bytes, savings_bytes, top_prefixes, low_reuse_segments })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts_shared_prefixes_and_memory_exactly() {
        let input = b"{\"tokens\":[1,2,3],\"segment\":\"a\"}\n{\"tokens\":[1,2,4],\"segment\":\"a\"}\n{\"tokens\":[9],\"segment\":\"b\"}\n";
        let requests = parse_jsonl(&input[..], 1024, 10, 20).unwrap();
        let report = estimate(&requests, &Config { bytes_per_token: 2, layers: 4, low_reuse_threshold: 0.0 }).unwrap();
        assert_eq!((report.unique_trie_nodes, report.shared_nodes), (5, 2));
        assert_eq!((report.unshared_bytes, report.shared_bytes, report.savings_bytes), (56, 40, 16));
    }
}
