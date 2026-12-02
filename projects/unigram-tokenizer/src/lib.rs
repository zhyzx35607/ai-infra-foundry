use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::BufRead;
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, Copy)]
pub struct CorpusLimits {
    pub max_bytes: usize,
    pub max_records: usize,
    pub max_line_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Io(String),
    Limit(String),
    InvalidModel(String),
    Unsegmentable(usize),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(message) | Self::Limit(message) | Self::InvalidModel(message) => {
                f.write_str(message)
            }
            Self::Unsegmentable(offset) => write!(f, "input cannot be segmented at byte {offset}"),
        }
    }
}

impl std::error::Error for Error {}

pub fn normalize(text: &str) -> String {
    text.nfkc().flat_map(char::to_lowercase).collect()
}

pub fn read_corpus<R: BufRead>(reader: R, limits: CorpusLimits) -> Result<Vec<String>, Error> {
    if limits.max_bytes == 0 || limits.max_records == 0 || limits.max_line_bytes == 0 {
        return Err(Error::Limit("corpus limits must be positive".into()));
    }
    let mut records = Vec::new();
    let mut consumed = 0usize;
    let mut line = Vec::new();
    let mut reader = reader;
    loop {
        line.clear();
        let read = reader
            .read_until(b'\n', &mut line)
            .map_err(|e| Error::Io(e.to_string()))?;
        if read == 0 {
            break;
        }
        consumed = consumed
            .checked_add(read)
            .ok_or_else(|| Error::Limit("corpus byte count overflow".into()))?;
        if consumed > limits.max_bytes {
            return Err(Error::Limit("corpus exceeds byte limit".into()));
        }
        if line.len() > limits.max_line_bytes {
            return Err(Error::Limit("corpus line exceeds byte limit".into()));
        }
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.is_empty() {
            continue;
        }
        if records.len() == limits.max_records {
            return Err(Error::Limit("corpus exceeds record limit".into()));
        }
        let value: serde_json::Value = serde_json::from_slice(&line)
            .map_err(|e| Error::Io(format!("invalid JSONL record: {e}")))?;
        let text = value
            .get("text")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                Error::Io("each JSONL record must contain string field 'text'".into())
            })?;
        records.push(normalize(text));
    }
    Ok(records)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Token {
    pub id: u32,
    pub text: String,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Model {
    pub version: u32,
    pub tokens: Vec<Token>,
}

impl Model {
    pub fn validate(&self) -> Result<(), Error> {
        if self.version != 1 || self.tokens.is_empty() {
            return Err(Error::InvalidModel(
                "model version or vocabulary is invalid".into(),
            ));
        }
        let mut seen = BTreeSet::new();
        for (expected, token) in self.tokens.iter().enumerate() {
            if token.id as usize != expected
                || token.text.is_empty()
                || !token.score.is_finite()
                || token.score > 0.0
                || !seen.insert(token.text.as_str())
            {
                return Err(Error::InvalidModel(
                    "token IDs, texts, or scores are invalid".into(),
                ));
            }
        }
        Ok(())
    }

    pub fn fingerprint(&self) -> String {
        let bytes = serde_json::to_vec(self).expect("model serialization is infallible");
        let mut hash = 0xcbf29ce484222325u64;
        for byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        format!("{hash:016x}")
    }

    pub fn encode(&self, input: &str, alternatives: usize) -> Result<Encoding, Error> {
        self.validate()?;
        let normalized = normalize(input);
        let chars: Vec<(usize, char)> = normalized.char_indices().collect();
        let mut best = vec![f64::NEG_INFINITY; chars.len() + 1];
        let mut back: Vec<Option<(usize, u32)>> = vec![None; chars.len() + 1];
        let by_text: HashMap<&str, &Token> =
            self.tokens.iter().map(|t| (t.text.as_str(), t)).collect();
        best[0] = 0.0;
        for start in 0..chars.len() {
            if !best[start].is_finite() {
                continue;
            }
            for end in start + 1..=chars.len() {
                let stop = if end == chars.len() {
                    normalized.len()
                } else {
                    chars[end].0
                };
                let begin = chars[start].0;
                if let Some(token) = by_text.get(&normalized[begin..stop]) {
                    let candidate = best[start] + token.score;
                    if candidate > best[end]
                        || (candidate == best[end]
                            && back[end].is_some_and(|(_, id)| token.id < id))
                    {
                        best[end] = candidate;
                        back[end] = Some((start, token.id));
                    }
                }
            }
        }
        if !best[chars.len()].is_finite() {
            return Err(Error::Unsegmentable(normalized.len()));
        }
        let mut pieces = Vec::new();
        let mut cursor = chars.len();
        while cursor > 0 {
            let (start, id) = back[cursor].ok_or(Error::Unsegmentable(cursor))?;
            pieces.push((start, cursor, id));
            cursor = start;
        }
        pieces.reverse();
        let mut segments = Vec::with_capacity(pieces.len());
        let mut output_ids = Vec::with_capacity(pieces.len());
        for (start, end, id) in pieces {
            let nstart = chars[start].0;
            let nend = if end == chars.len() {
                normalized.len()
            } else {
                chars[end].0
            };
            let original_start = normalized[..nstart]
                .chars()
                .count()
                .min(input.chars().count());
            let original_end = normalized[..nend]
                .chars()
                .count()
                .min(input.chars().count());
            let source_start = input
                .char_indices()
                .nth(original_start)
                .map_or(input.len(), |(i, _)| i);
            let source_end = input
                .char_indices()
                .nth(original_end)
                .map_or(input.len(), |(i, _)| i);
            let selected = &self.tokens[id as usize];
            let mut ranked: Vec<(f64, u32)> = self
                .tokens
                .iter()
                .filter(|token| normalized[nstart..nend].starts_with(&token.text))
                .map(|token| (token.score, token.id))
                .collect();
            ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let alternatives = ranked
                .into_iter()
                .take(alternatives.max(1))
                .map(|(_, token_id)| token_id)
                .collect();
            output_ids.push(id);
            segments.push(Segment {
                id,
                start: source_start,
                end: source_end,
                text: selected.text.clone(),
                score: selected.score,
                alternatives,
            });
        }
        Ok(Encoding {
            token_ids: output_ids,
            score: best[chars.len()],
            segments,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Segment {
    pub id: u32,
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub score: f64,
    pub alternatives: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Encoding {
    pub token_ids: Vec<u32>,
    pub score: f64,
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone, Copy)]
pub struct TrainConfig {
    pub min_vocab: usize,
    pub max_vocab: usize,
    pub max_token_chars: usize,
    pub min_frequency: u64,
    pub prune_fraction: f64,
}

pub fn train(corpus: &[String], config: TrainConfig) -> Result<Model, Error> {
    if corpus.is_empty()
        || config.min_vocab == 0
        || config.max_vocab < config.min_vocab
        || config.max_token_chars == 0
        || !(0.0..1.0).contains(&config.prune_fraction)
    {
        return Err(Error::InvalidModel(
            "training corpus or vocabulary constraints are invalid".into(),
        ));
    }
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut alphabet = BTreeSet::new();
    for text in corpus {
        let chars: Vec<char> = normalize(text).chars().collect();
        for (start, ch) in chars.iter().enumerate() {
            alphabet.insert(ch.to_string());
            for end in start + 1..=(start + config.max_token_chars).min(chars.len()) {
                *counts
                    .entry(chars[start..end].iter().collect())
                    .or_default() += 1;
            }
        }
    }
    if alphabet.len() > config.max_vocab {
        return Err(Error::InvalidModel(
            "max_vocab is smaller than the observed alphabet".into(),
        ));
    }
    counts.retain(|token, count| *count >= config.min_frequency || alphabet.contains(token));
    let mut candidates: Vec<(String, u64)> = counts.into_iter().collect();
    candidates.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let total: u64 = candidates.iter().map(|(_, count)| *count).sum();
    let mut selected = candidates;
    if selected.len() < config.min_vocab {
        return Err(Error::InvalidModel(
            "training corpus has fewer candidates than min_vocab".into(),
        ));
    }
    while selected.len() > config.max_vocab {
        let prune_count = ((selected.len() as f64 * config.prune_fraction).ceil() as usize).max(1);
        let removable = selected.len() - config.min_vocab;
        let mut removed = BTreeSet::new();
        for (token, _) in selected.iter().rev() {
            if !alphabet.contains(token) {
                removed.insert(token.clone());
                if removed.len() == prune_count.min(removable) {
                    break;
                }
            }
        }
        if removed.is_empty() {
            return Err(Error::InvalidModel(
                "vocabulary constraints cannot preserve the observed alphabet".into(),
            ));
        }
        selected.retain(|(token, _)| !removed.contains(token));
    }
    selected.sort_by(|a, b| a.0.cmp(&b.0));
    let denom = total.max(1) as f64;
    let tokens = selected
        .into_iter()
        .enumerate()
        .map(|(id, (text, count))| Token {
            id: id as u32,
            text,
            score: ((count as f64 + 0.1) / (denom + 0.1 * id as f64)).ln(),
        })
        .collect();
    let model = Model { version: 1, tokens };
    model.validate()?;
    Ok(model)
}

pub fn corpus_frequency(corpus: &[String]) -> BTreeMap<String, u64> {
    let mut frequencies = BTreeMap::new();
    for word in corpus {
        *frequencies.entry(normalize(word)).or_default() += 1;
    }
    frequencies
}
