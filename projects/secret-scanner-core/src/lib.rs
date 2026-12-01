use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Rule {
    pub id: String,
    pub prefix: String,
    pub min_len: usize,
    pub max_len: usize,
    #[serde(default)]
    pub min_entropy: f64,
    #[serde(default)]
    pub suppress: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Match {
    pub rule_id: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug)]
pub enum ScanError {
    InvalidRule(String),
    InputTooLarge { limit: usize },
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRule(message) => write!(f, "invalid rule: {message}"),
            Self::InputTooLarge { limit } => write!(f, "input exceeds {limit} byte limit"),
        }
    }
}

impl std::error::Error for ScanError {}

#[derive(Clone, Debug)]
pub struct Detector {
    rules: Vec<Rule>,
    max_candidate: usize,
    max_prefix: usize,
}

impl Detector {
    pub fn compile(rules: Vec<Rule>) -> Result<Self, ScanError> {
        for rule in &rules {
            if rule.id.is_empty() || rule.prefix.is_empty() {
                return Err(ScanError::InvalidRule(
                    "id and prefix must be non-empty".into(),
                ));
            }
            if rule.min_len == 0 || rule.max_len < rule.min_len || rule.max_len > 4096 {
                return Err(ScanError::InvalidRule(format!(
                    "{} has invalid candidate bounds",
                    rule.id
                )));
            }
            if !rule.min_entropy.is_finite() || !(0.0..=8.0).contains(&rule.min_entropy) {
                return Err(ScanError::InvalidRule(format!(
                    "{} has invalid entropy threshold",
                    rule.id
                )));
            }
        }
        let max_candidate = rules.iter().map(|r| r.max_len).max().unwrap_or(0);
        let max_prefix = rules.iter().map(|r| r.prefix.len()).max().unwrap_or(0);
        Ok(Self {
            rules,
            max_candidate,
            max_prefix,
        })
    }

    pub fn scan_chunks<I, B>(&self, chunks: I, input_limit: usize) -> Result<Vec<Match>, ScanError>
    where
        I: IntoIterator<Item = B>,
        B: AsRef<[u8]>,
    {
        let mut tail = Vec::new();
        let mut consumed = 0usize;
        let mut matches = Vec::new();
        for chunk in chunks {
            let bytes = chunk.as_ref();
            if consumed.saturating_add(bytes.len()) > input_limit {
                return Err(ScanError::InputTooLarge { limit: input_limit });
            }
            let base = consumed.saturating_sub(tail.len());
            let mut window = Vec::with_capacity(tail.len() + bytes.len());
            window.extend_from_slice(&tail);
            window.extend_from_slice(bytes);
            let final_chunk = false;
            self.scan_window(&window, base, final_chunk, &mut matches);
            consumed += bytes.len();
            let keep = self
                .max_candidate
                .saturating_add(self.max_prefix)
                .saturating_sub(1)
                .min(window.len());
            tail.clear();
            tail.extend_from_slice(&window[window.len() - keep..]);
        }
        // Tail starts before the last chunk. Final scan can see only candidates whose ends
        // fall in the final input, while deduplication handles previously completed matches.
        let base = consumed.saturating_sub(tail.len());
        self.scan_window(&tail, base, true, &mut matches);
        matches.sort_by(|a, b| {
            a.start
                .cmp(&b.start)
                .then(a.end.cmp(&b.end))
                .then(a.rule_id.cmp(&b.rule_id))
        });
        matches.dedup_by(|a, b| a.start == b.start && a.end == b.end && a.rule_id == b.rule_id);
        Ok(matches)
    }

    fn scan_window(&self, bytes: &[u8], base: usize, final_chunk: bool, output: &mut Vec<Match>) {
        for rule in &self.rules {
            let prefix = rule.prefix.as_bytes();
            let mut at = 0;
            while at + prefix.len() <= bytes.len() {
                let Some(relative) = find_subslice(&bytes[at..], prefix) else {
                    break;
                };
                let start = at + relative;
                let candidate_start = start + prefix.len();
                let mut end = candidate_start;
                while end < bytes.len()
                    && is_candidate_byte(bytes[end])
                    && end - candidate_start < rule.max_len
                {
                    end += 1;
                }
                let length = end - candidate_start;
                let incomplete = end == bytes.len() && !final_chunk;
                let too_long = end < bytes.len() && is_candidate_byte(bytes[end]);
                if !incomplete && !too_long && length >= rule.min_len && length <= rule.max_len {
                    let token = &bytes[candidate_start..end];
                    if !rule
                        .suppress
                        .iter()
                        .any(|s| contains_subslice(token, s.as_bytes()))
                        && entropy(token) >= rule.min_entropy
                    {
                        output.push(Match {
                            rule_id: rule.id.clone(),
                            start: base + start,
                            end: base + end,
                        });
                    }
                }
                at = start + 1;
            }
        }
    }
}

fn is_candidate_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'/')
}
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || find_subslice(haystack, needle).is_some()
}
fn entropy(bytes: &[u8]) -> f64 {
    if bytes.is_empty() {
        return 0.0;
    }
    let mut counts = [0usize; 256];
    for byte in bytes {
        counts[*byte as usize] += 1;
    }
    counts
        .iter()
        .filter(|count| **count > 0)
        .map(|count| {
            let probability = *count as f64 / bytes.len() as f64;
            -probability * probability.log2()
        })
        .sum()
}

pub fn redact(input: &[u8], matches: &[Match]) -> Vec<u8> {
    let mut ordered = matches.to_vec();
    ordered.sort_by_key(|m| (m.start, m.end));
    let mut out = Vec::with_capacity(input.len());
    let mut cursor = 0;
    for item in ordered {
        let start = item.start.min(input.len()).max(cursor);
        let end = item.end.min(input.len()).max(start);
        out.extend_from_slice(&input[cursor..start]);
        out.extend_from_slice(b"[REDACTED]");
        cursor = end;
    }
    out.extend_from_slice(&input[cursor..]);
    out
}

pub fn aggregate(matches: &[Match]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for item in matches {
        *counts.entry(item.rule_id.clone()).or_insert(0) += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    fn detector() -> Detector {
        Detector::compile(vec![Rule {
            id: "api-key".into(),
            prefix: "key_".into(),
            min_len: 8,
            max_len: 32,
            min_entropy: 2.0,
            suppress: vec!["example".into()],
        }])
        .unwrap()
    }
    #[test]
    fn detects_across_chunks_with_absolute_offsets_and_redacts_without_disclosure() {
        let input = [b"log key_abcd".as_slice(), b"EFGHijkl end"];
        let found = detector().scan_chunks(input, 64).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].start, found[0].end), (4, 20));
        let output = redact(b"log key_abcdEFGHijkl end", &found);
        assert_eq!(output, b"log [REDACTED] end");
        let report = serde_json::to_string(&found).unwrap();
        assert!(!report.contains("abcd"));
    }
    #[test]
    fn enforces_size_and_suppressors() {
        assert!(matches!(
            detector().scan_chunks([b"012345"], 5),
            Err(ScanError::InputTooLarge { .. })
        ));
        let found = detector()
            .scan_chunks([b"key_exampleABCDEFGH"], 64)
            .unwrap();
        assert!(found.is_empty());
    }
}
