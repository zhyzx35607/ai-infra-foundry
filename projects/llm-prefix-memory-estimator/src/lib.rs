use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::BufRead;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    #[serde(alias = "token_ids")]
    pub tokens: Vec<u32>,
    #[serde(default = "one")]
    pub weight: u64,
    #[serde(default)]
    pub segment: String,
    #[serde(default, alias = "token_costs")]
    pub token_bytes: Option<Vec<u64>>,
}

const fn one() -> u64 {
    1
}

#[derive(Clone, Copy, Debug)]
pub struct ParseLimits {
    pub max_line_bytes: usize,
    pub max_requests: usize,
    pub max_tokens_per_request: usize,
    pub max_total_tokens: usize,
}

impl Default for ParseLimits {
    fn default() -> Self {
        Self {
            max_line_bytes: 1_048_576,
            max_requests: 100_000,
            max_tokens_per_request: 1_000_000,
            max_total_tokens: 5_000_000,
        }
    }
}

/// Read one line without allowing a malicious line to grow an unbounded buffer.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, String> {
    let mut line = Vec::new();
    loop {
        let (take, has_newline) = {
            let buffer = reader.fill_buf().map_err(|error| error.to_string())?;
            if buffer.is_empty() {
                if line.is_empty() {
                    return Ok(None);
                }
                break;
            }
            match buffer.iter().position(|byte| *byte == b'\n') {
                Some(newline) => (newline, true),
                None => (buffer.len(), false),
            }
        };
        if line.len().saturating_add(take) > max_bytes {
            return Err(format!("line exceeds {max_bytes} bytes"));
        }
        {
            let buffer = reader.fill_buf().map_err(|error| error.to_string())?;
            line.extend_from_slice(&buffer[..take]);
        }
        reader.consume(take + usize::from(has_newline));
        if has_newline {
            break;
        }
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(Some(line))
}

pub fn parse_jsonl<R: BufRead>(
    reader: R,
    max_line_bytes: usize,
    max_requests: usize,
    max_tokens: usize,
) -> Result<Vec<Request>, String> {
    parse_jsonl_with_limits(
        reader,
        ParseLimits {
            max_line_bytes,
            max_requests,
            max_tokens_per_request: max_tokens,
            max_total_tokens: max_requests.saturating_mul(max_tokens),
        },
    )
}

pub fn parse_jsonl_with_limits<R: BufRead>(
    mut reader: R,
    limits: ParseLimits,
) -> Result<Vec<Request>, String> {
    let mut requests = Vec::new();
    let mut total_tokens = 0usize;
    let mut line_number = 0usize;
    while let Some(bytes) = read_bounded_line(&mut reader, limits.max_line_bytes)
        .map_err(|error| format!("line {}: {error}", line_number + 1))?
    {
        line_number += 1;
        let line = std::str::from_utf8(&bytes)
            .map_err(|error| format!("line {line_number}: input is not UTF-8: {error}"))?;
        if line.trim().is_empty() {
            continue;
        }
        if requests.len() >= limits.max_requests {
            return Err(format!(
                "line {line_number}: request count exceeds {}",
                limits.max_requests
            ));
        }
        let request: Request =
            serde_json::from_str(line).map_err(|error| format!("line {line_number}: {error}"))?;
        if request.weight == 0 {
            return Err(format!("line {line_number}: weight must be positive"));
        }
        if request.tokens.len() > limits.max_tokens_per_request {
            return Err(format!(
                "line {line_number}: token count exceeds {}",
                limits.max_tokens_per_request
            ));
        }
        if request
            .token_bytes
            .as_ref()
            .is_some_and(|costs| costs.len() != request.tokens.len())
        {
            return Err(format!(
                "line {line_number}: token_bytes length must match tokens length"
            ));
        }
        total_tokens = total_tokens
            .checked_add(request.tokens.len())
            .ok_or_else(|| format!("line {line_number}: total token count overflow"))?;
        if total_tokens > limits.max_total_tokens {
            return Err(format!(
                "line {line_number}: total token count exceeds {}",
                limits.max_total_tokens
            ));
        }
        requests.push(request);
    }
    Ok(requests)
}

#[derive(Clone, Debug)]
pub struct Config {
    /// Default bytes occupied by one token in one layer, used if a request has no `token_bytes`.
    pub bytes_per_token: u64,
    pub layers: u64,
    /// Report segments whose estimated reuse fraction is at or below this value.
    pub low_reuse_threshold: f64,
    pub top_prefix_limit: usize,
    pub low_reuse_segment_limit: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bytes_per_token: 1,
            layers: 1,
            low_reuse_threshold: 0.1,
            top_prefix_limit: 10,
            low_reuse_segment_limit: 50,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct TopPrefix {
    pub tokens: Vec<u32>,
    pub requests: u64,
    pub weighted_uses: u128,
    pub saved_bytes: u128,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SegmentReport {
    pub segment: String,
    pub requests: usize,
    pub weighted_requests: u128,
    pub weighted_tokens: u128,
    pub unique_prefix_nodes: usize,
    pub shared_prefix_nodes: usize,
    pub unshared_bytes: u128,
    pub shared_bytes: u128,
    pub savings_bytes: u128,
    pub reuse_fraction: f64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub requests: usize,
    pub weighted_requests: u128,
    pub weighted_tokens: u128,
    /// Number of distinct non-empty token prefixes in the logical trie.
    pub unique_prefix_nodes: usize,
    pub shared_prefix_nodes: usize,
    /// Radix-compressed node count includes the root, even for an empty workload.
    pub compressed_nodes: usize,
    pub compressed_edges: usize,
    pub compressed_terminal_nodes: usize,
    /// Total token IDs stored in compressed edge labels; equals `unique_prefix_nodes`.
    pub compressed_label_tokens: usize,
    pub unshared_bytes: u128,
    pub shared_bytes: u128,
    pub savings_bytes: u128,
    pub top_shared_prefixes: Vec<TopPrefix>,
    pub low_reuse_segments: Vec<SegmentReport>,
}

#[derive(Debug, Default)]
struct PrefixNode {
    token: Option<u32>,
    parent: Option<usize>,
    children: BTreeMap<u32, usize>,
    request_uses: u64,
    weighted_uses: u128,
    weighted_token_bytes: u128,
    max_token_bytes: u64,
    terminal_requests: u64,
}

#[derive(Debug, Default)]
struct Trie {
    nodes: Vec<PrefixNode>,
}

impl Trie {
    fn new() -> Self {
        Self {
            nodes: vec![PrefixNode::default()],
        }
    }

    fn insert(&mut self, request: &Request, fallback_bytes: u64) -> Result<(), String> {
        let mut current = 0usize;
        for (position, &token) in request.tokens.iter().enumerate() {
            let child = if let Some(&child) = self.nodes[current].children.get(&token) {
                child
            } else {
                let child = self.nodes.len();
                self.nodes.push(PrefixNode {
                    token: Some(token),
                    parent: Some(current),
                    ..PrefixNode::default()
                });
                self.nodes[current].children.insert(token, child);
                child
            };
            let token_bytes = request
                .token_bytes
                .as_ref()
                .map_or(fallback_bytes, |costs| costs[position]);
            let node = &mut self.nodes[child];
            node.request_uses = node
                .request_uses
                .checked_add(1)
                .ok_or("prefix request count overflow")?;
            node.weighted_uses = node
                .weighted_uses
                .checked_add(u128::from(request.weight))
                .ok_or("prefix weighted use count overflow")?;
            node.weighted_token_bytes = node
                .weighted_token_bytes
                .checked_add(
                    u128::from(token_bytes)
                        .checked_mul(u128::from(request.weight))
                        .ok_or("prefix weighted byte count overflow")?,
                )
                .ok_or("prefix weighted byte count overflow")?;
            node.max_token_bytes = node.max_token_bytes.max(token_bytes);
            current = child;
        }
        self.nodes[current].terminal_requests = self.nodes[current]
            .terminal_requests
            .checked_add(1)
            .ok_or("terminal request count overflow")?;
        Ok(())
    }

    fn compress(&self) -> Result<CompressedTrie, String> {
        let mut compressed = CompressedTrie {
            nodes: vec![CompressedNode {
                parent: None,
                label: Vec::new(),
                terminal: self.nodes[0].terminal_requests != 0,
            }],
        };
        let mut pending = Vec::new();
        for &child in self.nodes[0].children.values().rev() {
            pending.push((child, 0usize));
        }
        while let Some((start, parent)) = pending.pop() {
            let mut label = Vec::new();
            let mut end = start;
            loop {
                label.push(
                    self.nodes[end]
                        .token
                        .ok_or("non-root trie node has no token")?,
                );
                if self.nodes[end].terminal_requests != 0 || self.nodes[end].children.len() != 1 {
                    break;
                }
                end = *self.nodes[end]
                    .children
                    .values()
                    .next()
                    .ok_or("single-child trie node lost its child")?;
            }
            let compressed_index = compressed.nodes.len();
            compressed.nodes.push(CompressedNode {
                parent: Some(parent),
                label,
                terminal: self.nodes[end].terminal_requests != 0,
            });
            for &child in self.nodes[end].children.values().rev() {
                pending.push((child, compressed_index));
            }
        }
        let label_tokens = compressed.nodes.iter().try_fold(0usize, |sum, node| {
            sum.checked_add(node.label.len())
                .ok_or("compressed token label count overflow")
        })?;
        let edge_count = compressed
            .nodes
            .iter()
            .filter(|node| node.parent.is_some())
            .count();
        if label_tokens != self.nodes.len() - 1 || edge_count + 1 != compressed.nodes.len() {
            return Err("internal compressed trie accounting mismatch".into());
        }
        Ok(compressed)
    }

    fn shared_prefix_count(&self) -> usize {
        self.nodes
            .iter()
            .skip(1)
            .filter(|node| node.weighted_uses > 1)
            .count()
    }

    fn memory_bytes(&self, unit_bytes: u128) -> Result<u128, String> {
        self.nodes.iter().skip(1).try_fold(0u128, |sum, node| {
            let bytes = u128::from(node.max_token_bytes)
                .checked_mul(unit_bytes)
                .ok_or("shared memory estimate overflow")?;
            sum.checked_add(bytes)
                .ok_or_else(|| "shared memory estimate overflow".into())
        })
    }

    fn top_prefixes(&self, limit: usize, unit_bytes: u128) -> Result<Vec<TopPrefix>, String> {
        let mut lexical_ranks = vec![0usize; self.nodes.len()];
        let mut lexical_order = Vec::with_capacity(self.nodes.len());
        let mut pending = vec![0usize];
        while let Some(parent) = pending.pop() {
            lexical_order.push(parent);
            for &child in self.nodes[parent].children.values().rev() {
                pending.push(child);
            }
        }
        for (rank, index) in lexical_order.into_iter().enumerate() {
            lexical_ranks[index] = rank;
        }
        let mut candidates = Vec::new();
        for (index, node) in self.nodes.iter().enumerate().skip(1) {
            if node.weighted_uses <= 1 {
                continue;
            }
            let saved_bytes = node
                .weighted_token_bytes
                .checked_sub(u128::from(node.max_token_bytes))
                .and_then(|bytes| bytes.checked_mul(unit_bytes))
                .ok_or("prefix savings estimate overflow")?;
            candidates.push((index, saved_bytes, node.weighted_uses, node.request_uses));
        }
        candidates.sort_by(|left, right| {
            right
                .1
                .cmp(&left.1)
                .then_with(|| right.2.cmp(&left.2))
                .then_with(|| right.3.cmp(&left.3))
                .then_with(|| lexical_ranks[left.0].cmp(&lexical_ranks[right.0]))
        });
        candidates
            .into_iter()
            .take(limit)
            .map(|(index, saved_bytes, weighted_uses, requests)| {
                let mut tokens = Vec::new();
                let mut current = index;
                while let Some(parent) = self.nodes[current].parent {
                    tokens.push(self.nodes[current].token.ok_or("prefix token missing")?);
                    current = parent;
                }
                tokens.reverse();
                Ok(TopPrefix {
                    tokens,
                    requests,
                    weighted_uses,
                    saved_bytes,
                })
            })
            .collect()
    }
}

#[derive(Debug)]
struct CompressedNode {
    parent: Option<usize>,
    label: Vec<u32>,
    terminal: bool,
}

#[derive(Debug)]
struct CompressedTrie {
    nodes: Vec<CompressedNode>,
}

struct SegmentAccumulator {
    trie: Trie,
    requests: usize,
    weighted_requests: u128,
    weighted_tokens: u128,
    unshared_bytes: u128,
}

impl Default for SegmentAccumulator {
    fn default() -> Self {
        Self {
            trie: Trie::new(),
            requests: 0,
            weighted_requests: 0,
            weighted_tokens: 0,
            unshared_bytes: 0,
        }
    }
}

fn add_weighted_tokens(sum: u128, tokens: usize, weight: u64) -> Result<u128, String> {
    let weighted = (tokens as u128)
        .checked_mul(u128::from(weight))
        .ok_or("weighted token count overflow")?;
    sum.checked_add(weighted)
        .ok_or_else(|| "weighted token count overflow".into())
}

fn request_memory_bytes(
    request: &Request,
    fallback_bytes: u64,
    unit_bytes: u128,
) -> Result<u128, String> {
    let per_layer = request
        .tokens
        .iter()
        .enumerate()
        .try_fold(0u128, |sum, (position, _)| {
            let bytes = request
                .token_bytes
                .as_ref()
                .map_or(fallback_bytes, |costs| costs[position]);
            sum.checked_add(u128::from(bytes))
                .ok_or("request token memory overflow")
        })?;
    per_layer
        .checked_mul(unit_bytes)
        .and_then(|bytes| bytes.checked_mul(u128::from(request.weight)))
        .ok_or_else(|| "unshared memory estimate overflow".into())
}

fn segment_report(
    segment: String,
    accumulator: SegmentAccumulator,
    unit_bytes: u128,
) -> Result<SegmentReport, String> {
    let shared_bytes = accumulator.trie.memory_bytes(unit_bytes)?;
    let savings_bytes = accumulator
        .unshared_bytes
        .checked_sub(shared_bytes)
        .ok_or("shared memory estimate exceeds unshared estimate")?;
    let reuse_fraction = if accumulator.unshared_bytes == 0 {
        0.0
    } else {
        savings_bytes as f64 / accumulator.unshared_bytes as f64
    };
    Ok(SegmentReport {
        segment,
        requests: accumulator.requests,
        weighted_requests: accumulator.weighted_requests,
        weighted_tokens: accumulator.weighted_tokens,
        unique_prefix_nodes: accumulator.trie.nodes.len() - 1,
        shared_prefix_nodes: accumulator.trie.shared_prefix_count(),
        unshared_bytes: accumulator.unshared_bytes,
        shared_bytes,
        savings_bytes,
        reuse_fraction,
    })
}

pub fn estimate(requests: &[Request], config: &Config) -> Result<Report, String> {
    if !config.low_reuse_threshold.is_finite() || !(0.0..=1.0).contains(&config.low_reuse_threshold)
    {
        return Err("low reuse threshold must be between 0 and 1".into());
    }
    let unit_bytes = u128::from(config.layers);
    let mut trie = Trie::new();
    let mut segments = BTreeMap::<String, SegmentAccumulator>::new();
    let mut weighted_requests = 0u128;
    let mut weighted_tokens = 0u128;
    let mut unshared_bytes = 0u128;
    for request in requests {
        if request.weight == 0 {
            return Err("request weight must be positive".into());
        }
        if request
            .token_bytes
            .as_ref()
            .is_some_and(|costs| costs.len() != request.tokens.len())
        {
            return Err("token_bytes length must match tokens length".into());
        }
        weighted_requests = weighted_requests
            .checked_add(u128::from(request.weight))
            .ok_or("weighted request count overflow")?;
        weighted_tokens =
            add_weighted_tokens(weighted_tokens, request.tokens.len(), request.weight)?;
        let request_bytes = request_memory_bytes(request, config.bytes_per_token, unit_bytes)?;
        unshared_bytes = unshared_bytes
            .checked_add(request_bytes)
            .ok_or("unshared memory estimate overflow")?;
        trie.insert(request, config.bytes_per_token)?;

        let segment = segments.entry(request.segment.clone()).or_default();
        segment.requests = segment
            .requests
            .checked_add(1)
            .ok_or("segment request count overflow")?;
        segment.weighted_requests = segment
            .weighted_requests
            .checked_add(u128::from(request.weight))
            .ok_or("segment weighted request count overflow")?;
        segment.weighted_tokens = add_weighted_tokens(
            segment.weighted_tokens,
            request.tokens.len(),
            request.weight,
        )?;
        segment.unshared_bytes = segment
            .unshared_bytes
            .checked_add(request_bytes)
            .ok_or("segment unshared memory estimate overflow")?;
        segment.trie.insert(request, config.bytes_per_token)?;
    }

    let compressed = trie.compress()?;
    let compressed_nodes = compressed.nodes.len();
    let compressed_edges = compressed
        .nodes
        .iter()
        .filter(|node| node.parent.is_some())
        .count();
    let compressed_terminal_nodes = compressed.nodes.iter().filter(|node| node.terminal).count();
    let compressed_label_tokens = compressed.nodes.iter().try_fold(0usize, |sum, node| {
        sum.checked_add(node.label.len())
            .ok_or("compressed token label count overflow")
    })?;
    let unique_prefix_nodes = trie.nodes.len() - 1;
    let shared_bytes = trie.memory_bytes(unit_bytes)?;
    let savings_bytes = unshared_bytes
        .checked_sub(shared_bytes)
        .ok_or("shared memory estimate exceeds unshared estimate")?;
    let top_shared_prefixes = trie.top_prefixes(config.top_prefix_limit, unit_bytes)?;

    let mut low_reuse_segments = segments
        .into_iter()
        .map(|(name, accumulator)| segment_report(name, accumulator, unit_bytes))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|segment| segment.reuse_fraction <= config.low_reuse_threshold)
        .collect::<Vec<_>>();
    low_reuse_segments.sort_by(|left, right| {
        left.reuse_fraction
            .total_cmp(&right.reuse_fraction)
            .then_with(|| left.segment.cmp(&right.segment))
    });
    low_reuse_segments.truncate(config.low_reuse_segment_limit);
    Ok(Report {
        requests: requests.len(),
        weighted_requests,
        weighted_tokens,
        unique_prefix_nodes,
        shared_prefix_nodes: trie.shared_prefix_count(),
        compressed_nodes,
        compressed_edges,
        compressed_terminal_nodes,
        compressed_label_tokens,
        unshared_bytes,
        shared_bytes,
        savings_bytes,
        top_shared_prefixes,
        low_reuse_segments,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(input: &[u8]) -> Vec<Request> {
        parse_jsonl(input, 4096, 100, 100).expect("valid fixture")
    }

    #[test]
    fn exact_prefix_compression_memory_and_segment_reuse() {
        let requests = parse(
            b"{\"tokens\":[1,2,3],\"token_bytes\":[2,2,2],\"segment\":\"shared\"}\n\
              {\"tokens\":[1,2,4],\"token_bytes\":[2,2,2],\"segment\":\"shared\"}\n\
              {\"tokens\":[9,9],\"token_bytes\":[1,1],\"segment\":\"solo\"}\n",
        );
        let report = estimate(
            &requests,
            &Config {
                bytes_per_token: 1,
                layers: 2,
                low_reuse_threshold: 0.0,
                top_prefix_limit: 10,
                low_reuse_segment_limit: 10,
            },
        )
        .expect("valid workload");

        assert_eq!(report.requests, 3);
        assert_eq!(report.weighted_tokens, 8);
        assert_eq!(report.unique_prefix_nodes, 6);
        assert_eq!(report.shared_prefix_nodes, 2);
        assert_eq!(
            (
                report.compressed_nodes,
                report.compressed_edges,
                report.compressed_label_tokens
            ),
            (5, 4, 6)
        );
        assert_eq!(
            (
                report.unshared_bytes,
                report.shared_bytes,
                report.savings_bytes
            ),
            (28, 20, 8)
        );
        assert_eq!(
            report
                .top_shared_prefixes
                .iter()
                .map(|prefix| prefix.tokens.clone())
                .collect::<Vec<_>>(),
            vec![vec![1], vec![1, 2]]
        );
        let solo = report
            .low_reuse_segments
            .iter()
            .find(|segment| segment.segment == "solo")
            .expect("zero-reuse segment reported at threshold zero");
        assert_eq!(
            (solo.unshared_bytes, solo.shared_bytes, solo.savings_bytes),
            (4, 4, 0)
        );
        assert_eq!(solo.reuse_fraction, 0.0);
    }

    #[test]
    fn parser_enforces_line_request_token_cost_and_weight_limits() {
        let limits = ParseLimits {
            max_line_bytes: 128,
            max_requests: 2,
            max_tokens_per_request: 2,
            max_total_tokens: 3,
        };
        assert!(parse_jsonl_with_limits(&b"{\"tokens\":[1],\"weight\":0}\n"[..], limits).is_err());
        assert!(
            parse_jsonl_with_limits(&b"{\"tokens\":[1],\"token_bytes\":[1,2]}\n"[..], limits)
                .is_err()
        );
        assert!(parse_jsonl_with_limits(&b"{\"tokens\":[1,2,3]}\n"[..], limits).is_err());
        assert!(parse_jsonl_with_limits(
            &b"{\"tokens\":[1]}\n{\"tokens\":[2]}\n{\"tokens\":[3]}\n"[..],
            limits
        )
        .is_err());
        assert!(parse_jsonl_with_limits(&vec![b' '; 129][..], limits).is_err());
    }

    #[test]
    fn weights_cost_overrides_and_empty_prompts_are_checked() {
        let requests = parse(
            b"{\"token_ids\":[],\"weight\":3}\n{\"tokens\":[7],\"weight\":2,\"token_costs\":[4]}\n",
        );
        let report = estimate(
            &requests,
            &Config {
                bytes_per_token: 9,
                layers: 3,
                ..Config::default()
            },
        )
        .expect("valid workload");
        assert_eq!(report.weighted_requests, 5);
        assert_eq!(report.weighted_tokens, 2);
        assert_eq!(report.unique_prefix_nodes, 1);
        assert_eq!((report.unshared_bytes, report.shared_bytes), (24, 12));
        assert_eq!(report.compressed_nodes, 2);
    }

    #[test]
    fn repeated_weight_and_input_cost_disagreement_use_maximum_shared_cost() {
        let requests = vec![
            Request {
                tokens: vec![3],
                weight: 2,
                segment: String::new(),
                token_bytes: Some(vec![2]),
            },
            Request {
                tokens: vec![3],
                weight: 1,
                segment: String::new(),
                token_bytes: Some(vec![5]),
            },
        ];
        let report = estimate(
            &requests,
            &Config {
                layers: 2,
                ..Config::default()
            },
        )
        .expect("valid workload");
        assert_eq!(
            (
                report.unshared_bytes,
                report.shared_bytes,
                report.savings_bytes
            ),
            (18, 10, 8)
        );
        assert_eq!(report.top_shared_prefixes[0].weighted_uses, 3);
        assert_eq!(report.top_shared_prefixes[0].requests, 2);
        assert_eq!(report.top_shared_prefixes[0].saved_bytes, 8);
    }

    #[test]
    fn tied_prefix_order_is_lexical_and_independent_of_row_order() {
        let requests =
            parse(b"{\"tokens\":[3]}\n{\"tokens\":[3]}\n{\"tokens\":[1]}\n{\"tokens\":[1]}\n");
        let mut reversed = requests.clone();
        reversed.reverse();
        let report = estimate(&requests, &Config::default()).expect("valid workload");
        let reversed_report = estimate(&reversed, &Config::default()).expect("valid workload");
        assert_eq!(
            report.top_shared_prefixes,
            reversed_report.top_shared_prefixes
        );
        assert_eq!(
            report
                .top_shared_prefixes
                .iter()
                .map(|prefix| prefix.tokens.clone())
                .collect::<Vec<_>>(),
            vec![vec![1], vec![3]]
        );
    }
}
