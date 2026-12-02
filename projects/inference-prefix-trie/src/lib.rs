use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_REQUESTS: usize = 100_000;
pub const MAX_TOKENS_PER_REQUEST: usize = 1_000_000;
pub const MAX_TOTAL_TOKENS: usize = 10_000_000;
pub const MAX_TRIE_NODES: usize = 10_000_000;
const MAX_INPUT_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: String,
    pub tokens: Vec<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub requests: Vec<Request>,
}

impl Workload {
    pub fn parse(input: &str) -> Result<Self, String> {
        if input.len() > MAX_INPUT_BYTES {
            return Err("input exceeds byte limit".into());
        }
        let workload: Self =
            serde_json::from_str(input).map_err(|e| format!("invalid workload: {e}"))?;
        workload.validate()?;
        Ok(workload)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.requests.len() > MAX_REQUESTS {
            return Err("workload exceeds request limit".into());
        }
        let mut total = 0usize;
        let mut ids = std::collections::BTreeSet::new();
        for request in &self.requests {
            if request.id.is_empty() {
                return Err("request id must not be empty".into());
            }
            if !ids.insert(&request.id) {
                return Err(format!("duplicate request id {:?}", request.id));
            }
            if request.tokens.len() > MAX_TOKENS_PER_REQUEST {
                return Err(format!("request {:?} exceeds token limit", request.id));
            }
            total = total
                .checked_add(request.tokens.len())
                .ok_or("token count overflow")?;
            if total > MAX_TOTAL_TOKENS {
                return Err("workload exceeds total token limit".into());
            }
        }
        Ok(())
    }

    pub fn synthetic(
        seed: u64,
        requests: usize,
        prefix_tokens: usize,
        block_size: usize,
    ) -> Result<Self, String> {
        if requests == 0 || prefix_tokens == 0 || block_size == 0 {
            return Err("requests, prefix_tokens, and block_size must be positive".into());
        }
        if requests > MAX_REQUESTS || prefix_tokens.saturating_add(32) > MAX_TOKENS_PER_REQUEST {
            return Err("synthetic workload exceeds limits".into());
        }
        let mut rng = seed;
        let mut shared = Vec::with_capacity(prefix_tokens);
        for _ in 0..prefix_tokens {
            shared.push(next_random(&mut rng) as u32);
        }
        let mut result = Vec::with_capacity(requests);
        for i in 0..requests {
            let mut tokens = shared.clone();
            // A deterministic mutation cadence creates both exact sharing and divergent branches.
            let divergence = if i % 4 == 0 {
                prefix_tokens.min(block_size)
            } else {
                prefix_tokens
            };
            for token in tokens.iter_mut().take(prefix_tokens).skip(divergence) {
                *token = token.wrapping_add((i as u32).wrapping_mul(97).wrapping_add(1));
            }
            let suffix = 1 + (next_random(&mut rng) % 32) as usize;
            for _ in 0..suffix {
                tokens.push(next_random(&mut rng) as u32);
            }
            result.push(Request {
                id: format!("req-{i:06}"),
                tokens,
            });
        }
        let workload = Self { requests: result };
        workload.validate()?;
        Ok(workload)
    }
}

fn next_random(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

#[derive(Clone, Debug, Default)]
struct Node {
    terminal: usize,
    children: BTreeMap<u32, Edge>,
}

#[derive(Clone, Debug)]
struct Edge {
    label: Vec<u32>,
    child: Box<Node>,
}

#[derive(Clone, Debug, Default)]
pub struct PrefixTrie {
    root: Node,
    requests: usize,
    total_tokens: usize,
    nodes: usize,
}

impl PrefixTrie {
    pub fn build(workload: &Workload) -> Result<Self, String> {
        workload.validate()?;
        let mut trie = Self {
            root: Node::default(),
            requests: 0,
            total_tokens: 0,
            nodes: 1,
        };
        for request in &workload.requests {
            trie.insert(&request.tokens)?;
        }
        Ok(trie)
    }

    fn insert(&mut self, tokens: &[u32]) -> Result<(), String> {
        if self.nodes > MAX_TRIE_NODES {
            return Err("trie exceeds node limit".into());
        }
        insert_at(&mut self.root, tokens, &mut self.nodes);
        self.requests += 1;
        self.total_tokens = self
            .total_tokens
            .checked_add(tokens.len())
            .ok_or("token count overflow")?;
        if self.nodes > MAX_TRIE_NODES {
            return Err("trie exceeds node limit".into());
        }
        Ok(())
    }

    pub fn stats(&self) -> TrieStats {
        let mut shared_prefix_nodes = 0;
        let mut branching_nodes = 0;
        let mut compressed_edges = 0;
        measure(
            &self.root,
            &mut shared_prefix_nodes,
            &mut branching_nodes,
            &mut compressed_edges,
        );
        TrieStats {
            requests: self.requests,
            total_tokens: self.total_tokens,
            nodes: self.nodes,
            compressed_edges,
            branching_nodes,
            shared_prefix_nodes,
        }
    }

    pub fn common_prefix_len(&self, tokens: &[u32]) -> usize {
        let mut node = &self.root;
        let mut offset = 0;
        while offset < tokens.len() {
            let Some(edge) = node.children.get(&tokens[offset]) else {
                break;
            };
            let shared = common_prefix(&edge.label, &tokens[offset..]);
            offset += shared;
            if shared != edge.label.len() {
                break;
            }
            node = &edge.child;
        }
        offset
    }
}

fn insert_at(node: &mut Node, tokens: &[u32], nodes: &mut usize) {
    if tokens.is_empty() {
        node.terminal += 1;
        return;
    }
    let Some(mut edge) = node.children.remove(&tokens[0]) else {
        node.children.insert(
            tokens[0],
            Edge {
                label: tokens.to_vec(),
                child: Box::new(Node {
                    terminal: 1,
                    children: BTreeMap::new(),
                }),
            },
        );
        *nodes += 1;
        return;
    };
    let shared = common_prefix(&edge.label, tokens);
    if shared == edge.label.len() {
        insert_at(&mut edge.child, &tokens[shared..], nodes);
        node.children.insert(edge.label[0], edge);
        return;
    }
    let old_suffix = edge.label[shared..].to_vec();
    let mut branch = Node::default();
    branch.children.insert(
        old_suffix[0],
        Edge {
            label: old_suffix,
            child: edge.child,
        },
    );
    if shared == tokens.len() {
        branch.terminal = 1;
    } else {
        let new_suffix = tokens[shared..].to_vec();
        branch.children.insert(
            new_suffix[0],
            Edge {
                label: new_suffix,
                child: Box::new(Node {
                    terminal: 1,
                    children: BTreeMap::new(),
                }),
            },
        );
        *nodes += 1;
    }
    *nodes += 1; // split introduces an intermediate branch node
    let prefix = edge.label[..shared].to_vec();
    node.children.insert(
        prefix[0],
        Edge {
            label: prefix,
            child: Box::new(branch),
        },
    );
}

fn common_prefix(a: &[u32], b: &[u32]) -> usize {
    a.iter()
        .zip(b)
        .take_while(|(left, right)| left == right)
        .count()
}

fn measure(node: &Node, shared: &mut usize, branching: &mut usize, edges: &mut usize) {
    if node.children.len() > 1 {
        *branching += 1;
    }
    for edge in node.children.values() {
        *edges += 1;
        if descendants(&edge.child) > 1 {
            *shared += 1;
        }
        measure(&edge.child, shared, branching, edges);
    }
}

fn descendants(node: &Node) -> usize {
    node.terminal
        + node
            .children
            .values()
            .map(|edge| descendants(&edge.child))
            .sum::<usize>()
}

#[derive(Clone, Debug, Serialize)]
pub struct TrieStats {
    pub requests: usize,
    pub total_tokens: usize,
    pub nodes: usize,
    pub compressed_edges: usize,
    pub branching_nodes: usize,
    pub shared_prefix_nodes: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct RequestReuse {
    pub id: String,
    pub tokens: usize,
    pub common_prefix_tokens: usize,
    pub reusable_prefix_tokens: usize,
    pub prefill_tokens: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct CostReport {
    pub block_size: usize,
    pub alignment_assumption: String,
    pub independent_prefill_tokens: usize,
    pub shared_prefill_tokens: usize,
    pub saved_prefill_tokens: usize,
    pub savings_ratio: f64,
    pub requests: Vec<RequestReuse>,
    pub trie: TrieStats,
}

pub fn plan(workload: &Workload, block_size: usize) -> Result<CostReport, String> {
    workload.validate()?;
    if block_size == 0 {
        return Err("block_size must be positive".into());
    }
    let trie = PrefixTrie::build(workload)?;
    let independent = workload.requests.iter().try_fold(0usize, |sum, req| {
        sum.checked_add(req.tokens.len())
            .ok_or("prefill count overflow")
    })?;
    let mut seen: Vec<&[u32]> = Vec::new();
    let mut rows = Vec::with_capacity(workload.requests.len());
    let mut shared_cost = 0usize;
    for request in &workload.requests {
        let common = seen
            .iter()
            .map(|prior| common_prefix(prior, &request.tokens))
            .max()
            .unwrap_or(0);
        let reusable = common / block_size * block_size;
        let cost = request.tokens.len() - reusable;
        shared_cost = shared_cost
            .checked_add(cost)
            .ok_or("prefill count overflow")?;
        rows.push(RequestReuse {
            id: request.id.clone(),
            tokens: request.tokens.len(),
            common_prefix_tokens: common,
            reusable_prefix_tokens: reusable,
            prefill_tokens: cost,
        });
        seen.push(&request.tokens);
    }
    let saved = independent.saturating_sub(shared_cost);
    Ok(CostReport {
        block_size,
        alignment_assumption: "Only complete leading blocks are reusable; requests are grouped in input order and each request can reuse the deepest prior common prefix.".into(),
        independent_prefill_tokens: independent,
        shared_prefill_tokens: shared_cost,
        saved_prefill_tokens: saved,
        savings_ratio: if independent == 0 { 0.0 } else { saved as f64 / independent as f64 },
        requests: rows,
        trie: trie.stats(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workload(seqs: &[&[u32]]) -> Workload {
        Workload {
            requests: seqs
                .iter()
                .enumerate()
                .map(|(i, tokens)| Request {
                    id: format!("r{i}"),
                    tokens: tokens.to_vec(),
                })
                .collect(),
        }
    }

    #[test]
    fn aligned_reuse_matches_simple_reference_for_nested_disjoint_and_partial_prefixes() {
        let data = workload(&[&[1, 2, 3, 4], &[1, 2, 3], &[9, 8], &[1, 2, 7, 4]]);
        let report = plan(&data, 2).unwrap();
        let mut seen: Vec<&[u32]> = Vec::new();
        let mut expected = 0;
        for (request, row) in data.requests.iter().zip(&report.requests) {
            let common = seen
                .iter()
                .map(|prior| common_prefix(prior, &request.tokens))
                .max()
                .unwrap_or(0);
            let cost = request.tokens.len() - common / 2 * 2;
            assert_eq!(row.common_prefix_tokens, common);
            assert_eq!(row.prefill_tokens, cost);
            expected += cost;
            seen.push(&request.tokens);
        }
        assert_eq!(report.shared_prefill_tokens, expected);
        assert_eq!(report.independent_prefill_tokens, 13);
        assert_eq!(report.saved_prefill_tokens, 4);
    }

    #[test]
    fn validates_duplicate_ids_empty_ids_and_zero_alignment() {
        assert!(plan(&workload(&[&[1], &[2]]), 0).is_err());
        let duplicate = Workload {
            requests: vec![
                Request {
                    id: "x".into(),
                    tokens: vec![],
                },
                Request {
                    id: "x".into(),
                    tokens: vec![],
                },
            ],
        };
        assert!(duplicate.validate().is_err());
        let empty_id = Workload {
            requests: vec![Request {
                id: "".into(),
                tokens: vec![],
            }],
        };
        assert!(empty_id.validate().is_err());
    }

    #[test]
    fn radix_statistics_and_prefix_query_cover_split_edges() {
        let data = workload(&[&[10, 11, 12, 13], &[10, 11, 15], &[40, 41]]);
        let trie = PrefixTrie::build(&data).unwrap();
        assert_eq!(trie.common_prefix_len(&[10, 11, 99]), 2);
        assert_eq!(trie.common_prefix_len(&[10, 11, 12, 13]), 4);
        assert_eq!(trie.stats().requests, 3);
        assert!(trie.stats().branching_nodes > 0);
    }
}
