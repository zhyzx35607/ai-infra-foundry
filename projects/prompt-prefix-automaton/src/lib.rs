use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Node<T> {
    terminal: usize,
    children: BTreeMap<T, Edge<T>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Edge<T> {
    label: Vec<T>,
    child: Box<Node<T>>,
}

impl<T> Default for Node<T> {
    fn default() -> Self {
        Self {
            terminal: 0,
            children: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RadixTree<T> {
    root: Node<T>,
    sequences: usize,
}

impl<T> Default for RadixTree<T> {
    fn default() -> Self {
        Self {
            root: Node::default(),
            sequences: 0,
        }
    }
}

impl<T: Ord + Clone> RadixTree<T> {
    pub fn insert(&mut self, sequence: &[T]) {
        Self::insert_at(&mut self.root, sequence);
        self.sequences += 1;
    }

    fn insert_at(node: &mut Node<T>, remaining: &[T]) {
        if remaining.is_empty() {
            node.terminal += 1;
            return;
        }
        let Some(edge) = node.children.remove(&remaining[0]) else {
            node.children.insert(
                remaining[0].clone(),
                Edge {
                    label: remaining.to_vec(),
                    child: Box::new(Node {
                        terminal: 1,
                        children: BTreeMap::new(),
                    }),
                },
            );
            return;
        };
        let shared = common_prefix(&edge.label, remaining);
        if shared == edge.label.len() {
            let mut edge = edge;
            Self::insert_at(&mut edge.child, &remaining[shared..]);
            node.children.insert(edge.label[0].clone(), edge);
        } else {
            let old_suffix = edge.label[shared..].to_vec();
            let mut branch = Node::default();
            branch.children.insert(
                old_suffix[0].clone(),
                Edge {
                    label: old_suffix,
                    child: edge.child,
                },
            );
            if shared == remaining.len() {
                branch.terminal = 1;
            } else {
                let new_suffix = remaining[shared..].to_vec();
                branch.children.insert(
                    new_suffix[0].clone(),
                    Edge {
                        label: new_suffix,
                        child: Box::new(Node {
                            terminal: 1,
                            children: BTreeMap::new(),
                        }),
                    },
                );
            }
            let prefix = edge.label[..shared].to_vec();
            node.children.insert(
                prefix[0].clone(),
                Edge {
                    label: prefix,
                    child: Box::new(branch),
                },
            );
        }
    }

    pub fn remove(&mut self, sequence: &[T]) -> bool {
        if Self::remove_at(&mut self.root, sequence) {
            self.sequences -= 1;
            true
        } else {
            false
        }
    }

    fn remove_at(node: &mut Node<T>, remaining: &[T]) -> bool {
        if remaining.is_empty() {
            if node.terminal == 0 {
                return false;
            }
            node.terminal -= 1;
            return true;
        }
        let Some(mut edge) = node.children.remove(&remaining[0]) else {
            return false;
        };
        if remaining.len() < edge.label.len() || remaining[..edge.label.len()] != edge.label {
            node.children.insert(edge.label[0].clone(), edge);
            return false;
        }
        if !Self::remove_at(&mut edge.child, &remaining[edge.label.len()..]) {
            node.children.insert(edge.label[0].clone(), edge);
            return false;
        }
        if edge.child.terminal == 0 && edge.child.children.is_empty() {
            return true;
        }
        if edge.child.terminal == 0 && edge.child.children.len() == 1 {
            let (_, child_edge) = edge.child.children.pop_first().expect("one child exists");
            edge.label.extend(child_edge.label);
            edge.child = child_edge.child;
        }
        node.children.insert(edge.label[0].clone(), edge);
        true
    }

    pub fn longest_prefix(&self, query: &[T]) -> (usize, usize) {
        let mut node = &self.root;
        let mut offset = 0;
        let mut best = (0, node.terminal);
        while offset < query.len() {
            let Some(edge) = node.children.get(&query[offset]) else {
                break;
            };
            let shared = common_prefix(&edge.label, &query[offset..]);
            if shared != edge.label.len() {
                break;
            }
            offset += shared;
            node = &edge.child;
            if node.terminal > 0 {
                best = (offset, node.terminal);
            }
        }
        best
    }

    pub fn descendants(&self, prefix: &[T]) -> Vec<(Vec<T>, usize)> {
        let mut found = Vec::new();
        Self::collect_prefix(&self.root, prefix, 0, &mut Vec::new(), &mut found);
        found
    }

    fn collect_prefix(
        node: &Node<T>,
        prefix: &[T],
        offset: usize,
        path: &mut Vec<T>,
        found: &mut Vec<(Vec<T>, usize)>,
    ) {
        if offset == prefix.len() {
            Self::collect_all(node, path, found);
            return;
        }
        let Some(edge) = node.children.get(&prefix[offset]) else {
            return;
        };
        let shared = common_prefix(&edge.label, &prefix[offset..]);
        if shared == 0 || (shared < edge.label.len() && offset + shared != prefix.len()) {
            return;
        }
        path.extend(edge.label.iter().cloned());
        if offset + shared == prefix.len() {
            Self::collect_all(&edge.child, path, found);
        } else if shared == edge.label.len() {
            Self::collect_prefix(&edge.child, prefix, offset + shared, path, found);
        }
        path.truncate(path.len() - edge.label.len());
    }

    fn collect_all(node: &Node<T>, path: &mut Vec<T>, found: &mut Vec<(Vec<T>, usize)>) {
        if node.terminal > 0 {
            found.push((path.clone(), node.terminal));
        }
        for edge in node.children.values() {
            path.extend(edge.label.iter().cloned());
            Self::collect_all(&edge.child, path, found);
            path.truncate(path.len() - edge.label.len());
        }
    }

    pub fn sequence_count(&self) -> usize {
        self.sequences
    }

    pub fn stats(&self) -> Statistics {
        let mut stats = Statistics::default();
        Self::measure(&self.root, &mut stats);
        stats.sequences = self.sequences;
        stats.shared_token_savings = stats
            .logical_tokens
            .saturating_sub(stats.stored_edge_tokens);
        stats.estimated_storage_bytes = stats
            .stored_edge_tokens
            .saturating_mul(std::mem::size_of::<T>())
            .saturating_add(stats.nodes.saturating_mul(std::mem::size_of::<usize>() * 3));
        stats
    }

    fn measure(node: &Node<T>, stats: &mut Statistics) {
        stats.nodes += 1;
        for edge in node.children.values() {
            stats.stored_edge_tokens += edge.label.len();
            stats.logical_tokens += edge.label.len() * terminal_count(&edge.child);
            Self::measure(&edge.child, stats);
        }
    }
}

fn terminal_count<T>(node: &Node<T>) -> usize {
    node.terminal
        + node
            .children
            .values()
            .map(|edge| terminal_count(&edge.child))
            .sum::<usize>()
}

fn common_prefix<T: Eq>(left: &[T], right: &[T]) -> usize {
    left.iter().zip(right).take_while(|(a, b)| a == b).count()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Statistics {
    pub sequences: usize,
    pub nodes: usize,
    pub logical_tokens: usize,
    pub stored_edge_tokens: usize,
    pub shared_token_savings: usize,
    pub estimated_storage_bytes: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    Insert { id: String, tokens: Vec<u32> },
    Remove { id: String },
    Lookup { tokens: Vec<u32> },
    Descendants { prefix: Vec<u32> },
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ReplayEntry {
    pub operation: Operation,
    pub result: serde_json::Value,
    pub radix: Statistics,
    pub trie_nodes: usize,
    pub comparison: ComparativeStatistics,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ComparativeStatistics {
    pub radix: Statistics,
    pub trie_nodes: usize,
    pub trie_edge_tokens: usize,
    pub trie_estimated_storage_bytes: usize,
}

#[derive(Default)]
struct TrieNode {
    terminal: usize,
    children: BTreeMap<u32, TrieNode>,
}

impl TrieNode {
    fn insert(&mut self, seq: &[u32]) {
        let mut n = self;
        for token in seq {
            n = n.children.entry(*token).or_default();
        }
        n.terminal += 1;
    }
    fn remove(&mut self, seq: &[u32]) -> bool {
        if seq.is_empty() {
            if self.terminal == 0 {
                return false;
            }
            self.terminal -= 1;
            return true;
        }
        let Some(child) = self.children.get_mut(&seq[0]) else {
            return false;
        };
        if !child.remove(&seq[1..]) {
            return false;
        }
        if child.terminal == 0 && child.children.is_empty() {
            self.children.remove(&seq[0]);
        }
        true
    }
    fn count_nodes(&self) -> usize {
        1 + self.children.values().map(Self::count_nodes).sum::<usize>()
    }
    fn count_edges(&self) -> usize {
        self.children.len()
            + self.children.values().map(Self::count_edges).sum::<usize>()
    }
}

fn compare_statistics(radix: &RadixTree<u32>, trie: &TrieNode) -> ComparativeStatistics {
    let trie_nodes = trie.count_nodes();
    let trie_edge_tokens = trie.count_edges();
    ComparativeStatistics {
        radix: radix.stats(),
        trie_nodes,
        trie_edge_tokens,
        trie_estimated_storage_bytes: trie_edge_tokens * std::mem::size_of::<u32>()
            + trie_nodes * std::mem::size_of::<usize>() * 3,
    }
}

pub fn replay(operations: &[Operation]) -> Result<Vec<ReplayEntry>, String> {
    let mut radix = RadixTree::<u32>::default();
    let mut trie = TrieNode::default();
    let mut active = BTreeMap::<String, Vec<u32>>::new();
    let mut output = Vec::new();
    for operation in operations {
        let result = match operation {
            Operation::Insert { id, tokens } => {
                if id.trim().is_empty() || tokens.is_empty() {
                    return Err("insert requires a non-empty id and token sequence".into());
                }
                if active.contains_key(id) {
                    return Err(format!("duplicate active id {id:?}"));
                }
                radix.insert(tokens);
                trie.insert(tokens);
                active.insert(id.clone(), tokens.clone());
                serde_json::json!({"inserted": true})
            }
            Operation::Remove { id } => {
                let tokens = active
                    .remove(id)
                    .ok_or_else(|| format!("unknown id {id:?}"))?;
                if !radix.remove(&tokens) || !trie.remove(&tokens) {
                    return Err("index/reference divergence during removal".into());
                }
                serde_json::json!({"removed": true})
            }
            Operation::Lookup { tokens } => {
                let result = radix.longest_prefix(tokens);
                let reference = reference_longest(&trie, tokens);
                if result != reference {
                    return Err("radix/reference lookup divergence".into());
                }
                serde_json::json!({"matched_tokens": result.0, "multiplicity": result.1})
            }
            Operation::Descendants { prefix } => {
                let result = radix.descendants(prefix);
                let reference = reference_descendants(&trie, prefix);
                if result != reference {
                    return Err("radix/reference descendant divergence".into());
                }
                serde_json::to_value(result).map_err(|error| error.to_string())?
            }
        };
        let comparison = compare_statistics(&radix, &trie);
        output.push(ReplayEntry {
            operation: operation.clone(),
            result,
            radix: radix.stats(),
            trie_nodes: trie.count_nodes(),
            comparison,
        });
    }
    Ok(output)
}

fn reference_longest(root: &TrieNode, query: &[u32]) -> (usize, usize) {
    let mut node = root;
    let mut best = (0, node.terminal);
    for (index, token) in query.iter().enumerate() {
        let Some(next) = node.children.get(token) else {
            break;
        };
        node = next;
        if node.terminal > 0 {
            best = (index + 1, node.terminal);
        }
    }
    best
}

fn reference_descendants(root: &TrieNode, prefix: &[u32]) -> Vec<(Vec<u32>, usize)> {
    let mut node = root;
    for token in prefix {
        let Some(next) = node.children.get(token) else {
            return Vec::new();
        };
        node = next;
    }
    fn collect(node: &TrieNode, path: &mut Vec<u32>, out: &mut Vec<(Vec<u32>, usize)>) {
        if node.terminal > 0 {
            out.push((path.clone(), node.terminal));
        }
        for (token, child) in &node.children {
            path.push(*token);
            collect(child, path, out);
            path.pop();
        }
    }
    let mut out = Vec::new();
    collect(node, &mut prefix.to_vec(), &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_merge_prefix_queries_and_reference_replay_are_deterministic() {
        let operations = vec![
            Operation::Insert {
                id: "a".into(),
                tokens: vec![1, 2, 3],
            },
            Operation::Insert {
                id: "b".into(),
                tokens: vec![1, 2, 4],
            },
            Operation::Insert {
                id: "c".into(),
                tokens: vec![1, 2],
            },
            Operation::Lookup {
                tokens: vec![1, 2, 3, 9],
            },
            Operation::Descendants { prefix: vec![1, 2] },
            Operation::Remove { id: "b".into() },
            Operation::Remove { id: "c".into() },
            Operation::Lookup {
                tokens: vec![1, 2, 3],
            },
        ];
        let first = replay(&operations).unwrap();
        let second = replay(&operations).unwrap();
        assert_eq!(first, second);
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        assert_eq!(
            first[3].result,
            serde_json::json!({"matched_tokens": 3, "multiplicity": 1})
        );
        assert_eq!(
            first[4].result,
            serde_json::json!([[[1, 2], 1], [[1, 2, 3], 1], [[1, 2, 4], 1]])
        );
    }

    #[test]
    fn duplicate_sequences_have_multiplicity_and_are_removed_one_at_a_time() {
        let mut tree = RadixTree::default();
        tree.insert(&[7, 8]);
        tree.insert(&[7, 8]);
        assert_eq!(tree.longest_prefix(&[7, 8, 9]), (2, 2));
        assert!(tree.remove(&[7, 8]));
        assert_eq!(tree.longest_prefix(&[7, 8]), (2, 1));
        assert!(!tree.remove(&[7, 9]));
    }
}
