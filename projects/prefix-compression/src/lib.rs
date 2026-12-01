use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{BufRead, Read},
};

pub const DEFAULT_MAX_LINE_BYTES: usize = 1_048_576;
pub const DEFAULT_MAX_TOKENS: usize = 65_536;

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub tokens: Vec<u32>,
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Invalid { line: usize, message: String },
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Invalid { line, message } => write!(f, "line {line}: {message}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

pub fn read_jsonl<R: BufRead>(
    reader: R,
    max_line: usize,
    max_tokens: usize,
) -> Result<Vec<Request>, Error> {
    let mut out = Vec::new();
    let mut ids = std::collections::BTreeSet::new();
    let mut reader = reader;
    let mut buf = Vec::new();
    let mut line_no = 0;
    loop {
        buf.clear();
        let read = reader
            .by_ref()
            .take(max_line.saturating_add(1) as u64)
            .read_until(b'\n', &mut buf)?;
        if read == 0 {
            break;
        }
        line_no += 1;
        if buf.len() > max_line {
            return Err(Error::Invalid {
                line: line_no,
                message: format!("line exceeds {max_line} bytes"),
            });
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
        }
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
        let line = std::str::from_utf8(&buf).map_err(|e| Error::Invalid {
            line: line_no,
            message: e.to_string(),
        })?;
        if line.trim().is_empty() {
            continue;
        }
        let req: Request = serde_json::from_str(line).map_err(|e| Error::Invalid {
            line: line_no,
            message: e.to_string(),
        })?;
        if req.id.trim().is_empty() {
            return Err(Error::Invalid {
                line: line_no,
                message: "id must not be empty".into(),
            });
        }
        if !ids.insert(req.id.clone()) {
            return Err(Error::Invalid {
                line: line_no,
                message: format!("duplicate id {:?}", req.id),
            });
        }
        if req.tokens.is_empty() {
            return Err(Error::Invalid {
                line: line_no,
                message: "tokens must not be empty".into(),
            });
        }
        if req.tokens.len() > max_tokens {
            return Err(Error::Invalid {
                line: line_no,
                message: format!("token sequence exceeds {max_tokens} tokens"),
            });
        }
        out.push(req);
    }
    Ok(out)
}

#[derive(Default, Clone)]
struct Node {
    children: BTreeMap<u32, Node>,
    terminal_count: usize,
    subtree_count: usize,
}
#[derive(Default, Clone)]
pub struct RadixTree {
    root: Node,
    sequences: usize,
}
impl RadixTree {
    pub fn insert(&mut self, tokens: &[u32]) {
        self.sequences += 1;
        let mut n = &mut self.root;
        n.subtree_count += 1;
        for t in tokens {
            n = n.children.entry(*t).or_default();
            n.subtree_count += 1;
        }
        n.terminal_count += 1;
    }
    pub fn prefix_count(&self, prefix: &[u32]) -> usize {
        let mut n = &self.root;
        for t in prefix {
            match n.children.get(t) {
                Some(next) => n = next,
                None => return 0,
            }
        }
        n.subtree_count
    }
    pub fn subtree_count(&self, prefix: &[u32]) -> usize {
        self.prefix_count(prefix)
    }
    pub fn sequences(&self) -> usize {
        self.sequences
    }
    pub fn traverse(&self) -> Vec<(Vec<u32>, usize, usize)> {
        fn walk(n: &Node, path: &mut Vec<u32>, o: &mut Vec<(Vec<u32>, usize, usize)>) {
            if !path.is_empty() {
                o.push((path.clone(), n.terminal_count, n.subtree_count));
            }
            for (t, c) in &n.children {
                path.push(*t);
                walk(c, path, o);
                path.pop();
            }
        }
        let mut o = Vec::new();
        walk(&self.root, &mut Vec::new(), &mut o);
        o
    }
}

#[derive(Debug, Serialize, PartialEq)]
pub struct RequestSaving {
    pub id: String,
    pub tokens: usize,
    pub reused_tokens: usize,
    pub saved_tokens: usize,
}
#[derive(Debug, Serialize, PartialEq)]
pub struct Report {
    pub requests: usize,
    pub total_tokens: usize,
    pub unique_tokens: usize,
    pub shared_prefix_tokens: usize,
    pub estimated_cache_tokens: usize,
    pub estimated_cache_bytes: usize,
    pub savings: Vec<RequestSaving>,
    pub tree: Vec<(Vec<u32>, usize, usize)>,
}
pub fn analyze(requests: &[Request], bytes_per_token: usize) -> Report {
    let mut tree = RadixTree::default();
    let mut savings = Vec::new();
    let mut total = 0;
    let mut shared = 0;
    for r in requests {
        let mut common = 0;
        while common < r.tokens.len() && tree.prefix_count(&r.tokens[..=common]) > 0 {
            common += 1;
        }
        tree.insert(&r.tokens);
        total += r.tokens.len();
        shared += common;
        savings.push(RequestSaving {
            id: r.id.clone(),
            tokens: r.tokens.len(),
            reused_tokens: common,
            saved_tokens: common,
        });
    }
    let unique = total - shared;
    Report {
        requests: requests.len(),
        total_tokens: total,
        unique_tokens: unique,
        shared_prefix_tokens: shared,
        estimated_cache_tokens: unique,
        estimated_cache_bytes: unique.saturating_mul(bytes_per_token),
        savings,
        tree: tree.traverse(),
    }
}

pub fn synthetic(
    count: usize,
    length: usize,
    shared: usize,
    branches: usize,
    seed: u64,
) -> Vec<Request> {
    let mut state = seed;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 32) as u32
    };
    let base = shared.min(length);
    (0..count)
        .map(|i| {
            let mut tokens = (0u32..base as u32).map(|x| x + 1).collect::<Vec<_>>();
            while tokens.len() < length {
                let x = next();
                tokens.push(1_000_000 + ((i % branches.max(1)) as u32) * length as u32 + x % 97);
            }
            Request {
                id: format!("request-{i:06}"),
                tokens,
            }
        })
        .collect()
}

pub fn bounded_read<R: Read>(r: R, max: usize) -> std::io::Result<Vec<u8>> {
    let mut b = Vec::new();
    r.take(max as u64 + 1).read_to_end(&mut b)?;
    if b.len() > max {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "input exceeds limit",
        ));
    }
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_disjoint_and_shared_accounting() {
        let a = vec![
            Request {
                id: "a".into(),
                tokens: vec![1, 2],
            },
            Request {
                id: "b".into(),
                tokens: vec![3, 4],
            },
        ];
        let r = analyze(&a, 4);
        assert_eq!(
            (r.total_tokens, r.unique_tokens, r.shared_prefix_tokens),
            (4, 4, 0)
        );
        let b = vec![
            Request {
                id: "a".into(),
                tokens: vec![1, 2, 3],
            },
            Request {
                id: "b".into(),
                tokens: vec![1, 2, 4],
            },
        ];
        let r = analyze(&b, 2);
        assert_eq!(
            (
                r.total_tokens,
                r.unique_tokens,
                r.shared_prefix_tokens,
                r.estimated_cache_bytes
            ),
            (6, 4, 2, 8)
        );
        assert_eq!(r.savings[1].saved_tokens, 2);
    }
    #[test]
    fn radix_counts_and_trace_validation() {
        let mut t = RadixTree::default();
        t.insert(&[1, 2]);
        t.insert(&[1, 2, 3]);
        assert_eq!(t.subtree_count(&[1, 2]), 2);
        assert_eq!(t.prefix_count(&[9]), 0);
        let input = b"{\"id\":\"x\",\"tokens\":[1]}\n{\"id\":\"x\",\"tokens\":[2]}\n";
        assert!(read_jsonl(&input[..], 100, 10).is_err());
    }
}
