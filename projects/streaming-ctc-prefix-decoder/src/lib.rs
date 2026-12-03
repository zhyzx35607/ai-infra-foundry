//! Streaming, log-domain CTC prefix beam search.
//!
//! Frames are supplied as raw logits. Each frame is normalized with a stable
//! log-softmax before the standard blank/nonblank prefix recurrence is applied.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

const NEG_INFINITY: f64 = f64::NEG_INFINITY;

/// Controls vocabulary, deterministic beam pruning, and bounded prefix length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoderConfig {
    pub vocabulary_size: usize,
    pub blank_id: usize,
    pub beam_width: usize,
    /// Keep this many highest-logit nonblank tokens per frame. Blank is always
    /// considered separately and does not consume this limit.
    pub token_prune: Option<usize>,
    /// Maximum number of emitted labels in any retained prefix.
    pub max_prefix_len: usize,
}

impl Default for DecoderConfig {
    fn default() -> Self {
        Self {
            vocabulary_size: 2,
            blank_id: 0,
            beam_width: 16,
            token_prune: None,
            max_prefix_len: 256,
        }
    }
}

/// Errors from decoder configuration, frame validation, or lexicon setup.
#[derive(Debug, Clone, PartialEq)]
pub enum DecodeError {
    InvalidConfiguration(&'static str),
    FrameWidth {
        expected: usize,
        actual: usize,
    },
    InvalidLogit {
        token: usize,
        kind: &'static str,
    },
    InvalidLexiconBonus,
    MissingLexiconPrefix(Vec<usize>),
    LexiconTokenOutOfRange {
        token: usize,
        vocabulary_size: usize,
    },
    LexiconContainsBlank(usize),
    LexiconTransitionAlreadyExists {
        prefix: Vec<usize>,
        token: usize,
    },
    ScoreOverflow,
    FrameCounterOverflow,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfiguration(message) => {
                write!(f, "invalid decoder configuration: {message}")
            }
            Self::FrameWidth { expected, actual } => {
                write!(f, "frame has {actual} logits; expected {expected}")
            }
            Self::InvalidLogit { token, kind } => {
                write!(f, "invalid logit at token {token}: {kind}")
            }
            Self::InvalidLexiconBonus => write!(f, "lexicon bonus must be finite"),
            Self::MissingLexiconPrefix(prefix) => {
                write!(f, "lexicon prefix {prefix:?} has not been inserted")
            }
            Self::LexiconTokenOutOfRange {
                token,
                vocabulary_size,
            } => write!(
                f,
                "lexicon token {token} is outside vocabulary size {vocabulary_size}"
            ),
            Self::LexiconContainsBlank(blank) => {
                write!(
                    f,
                    "lexicon transitions cannot contain the blank token {blank}"
                )
            }
            Self::LexiconTransitionAlreadyExists { prefix, token } => write!(
                f,
                "lexicon transition from {prefix:?} on token {token} already exists"
            ),
            Self::ScoreOverflow => write!(f, "decoder score overflowed floating-point range"),
            Self::FrameCounterOverflow => write!(f, "processed frame counter overflowed"),
        }
    }
}

impl Error for DecodeError {}

#[derive(Debug, Clone)]
struct TrieNode {
    edges: BTreeMap<usize, (usize, f64)>,
}

/// A token trie whose transitions can add a finite log-score bonus.
///
/// Add transitions in prefix order: insert `[] -> a`, then `[a] -> b`, and so
/// on. A missing transition rejects that emitted extension. The root state is
/// always node zero.
#[derive(Debug, Clone)]
pub struct LexiconTrie {
    nodes: Vec<TrieNode>,
}

impl Default for LexiconTrie {
    fn default() -> Self {
        Self::new()
    }
}

impl LexiconTrie {
    pub fn new() -> Self {
        Self {
            nodes: vec![TrieNode {
                edges: BTreeMap::new(),
            }],
        }
    }

    /// Adds one trie edge from `prefix` on `token`, with an additive score.
    pub fn add_transition(
        &mut self,
        prefix: &[usize],
        token: usize,
        additive_bonus: f64,
    ) -> Result<(), DecodeError> {
        if !additive_bonus.is_finite() {
            return Err(DecodeError::InvalidLexiconBonus);
        }
        let source = self
            .find_state(prefix)
            .ok_or_else(|| DecodeError::MissingLexiconPrefix(prefix.to_vec()))?;
        if self.nodes[source].edges.contains_key(&token) {
            return Err(DecodeError::LexiconTransitionAlreadyExists {
                prefix: prefix.to_vec(),
                token,
            });
        }
        let target = self.nodes.len();
        self.nodes.push(TrieNode {
            edges: BTreeMap::new(),
        });
        self.nodes[source]
            .edges
            .insert(token, (target, additive_bonus));
        Ok(())
    }

    fn find_state(&self, prefix: &[usize]) -> Option<usize> {
        let mut state = 0;
        for token in prefix {
            state = self.nodes.get(state)?.edges.get(token)?.0;
        }
        Some(state)
    }

    fn transition(&self, state: usize, token: usize) -> Option<(usize, f64)> {
        self.nodes.get(state)?.edges.get(&token).copied()
    }

    fn validate(&self, config: &DecoderConfig) -> Result<(), DecodeError> {
        for node in &self.nodes {
            for (&token, &(_, bonus)) in &node.edges {
                if token >= config.vocabulary_size {
                    return Err(DecodeError::LexiconTokenOutOfRange {
                        token,
                        vocabulary_size: config.vocabulary_size,
                    });
                }
                if token == config.blank_id {
                    return Err(DecodeError::LexiconContainsBlank(config.blank_id));
                }
                if !bonus.is_finite() {
                    return Err(DecodeError::InvalidLexiconBonus);
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct PrefixProbability {
    blank: f64,
    nonblank: f64,
    lexicon_state: usize,
}

impl PrefixProbability {
    fn empty(lexicon_state: usize) -> Self {
        Self {
            blank: NEG_INFINITY,
            nonblank: NEG_INFINITY,
            lexicon_state,
        }
    }

    fn total(&self) -> Result<f64, DecodeError> {
        log_add(self.blank, self.nonblank)
    }
}

/// A completed or currently active output prefix and its CTC mass split.
#[derive(Debug, Clone, PartialEq)]
pub struct Hypothesis {
    pub tokens: Vec<usize>,
    pub score: f64,
    pub blank_score: f64,
    pub nonblank_score: f64,
}

/// Result for one consumed frame. `frame_index` is zero-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepStats {
    pub frame_index: usize,
    pub active_prefixes: usize,
    /// True when every class was impossible (`-inf`); the beam is then empty.
    pub impossible_frame: bool,
}

/// In-memory checkpoint containing all information needed to resume decoding.
#[derive(Debug, Clone)]
pub struct DecoderSnapshot {
    config: DecoderConfig,
    lexicon: Option<LexiconTrie>,
    beam: BTreeMap<Vec<usize>, PrefixProbability>,
    frames_processed: usize,
}

/// Stateful prefix beam decoder. Each call consumes complete frames in order.
#[derive(Debug, Clone)]
pub struct StreamingDecoder {
    config: DecoderConfig,
    lexicon: Option<LexiconTrie>,
    beam: BTreeMap<Vec<usize>, PrefixProbability>,
    frames_processed: usize,
}

impl StreamingDecoder {
    pub fn new(config: DecoderConfig) -> Result<Self, DecodeError> {
        validate_config(&config)?;
        let mut beam = BTreeMap::new();
        let mut initial = PrefixProbability::empty(0);
        initial.blank = 0.0;
        beam.insert(Vec::new(), initial);
        Ok(Self {
            config,
            lexicon: None,
            beam,
            frames_processed: 0,
        })
    }

    pub fn with_lexicon(config: DecoderConfig, lexicon: LexiconTrie) -> Result<Self, DecodeError> {
        validate_config(&config)?;
        lexicon.validate(&config)?;
        let mut decoder = Self::new(config)?;
        decoder.lexicon = Some(lexicon);
        Ok(decoder)
    }

    /// Starts a fresh stream while retaining configuration and lexicon.
    pub fn reset(&mut self) {
        self.beam.clear();
        let mut initial = PrefixProbability::empty(0);
        initial.blank = 0.0;
        self.beam.insert(Vec::new(), initial);
        self.frames_processed = 0;
    }

    /// Consumes one frame of raw logits. Invalid frames leave decoder state
    /// unchanged; an all-impossible frame advances time and clears the beam.
    pub fn push_frame(&mut self, logits: &[f64]) -> Result<StepStats, DecodeError> {
        let log_probs = normalize_logits(logits, self.config.vocabulary_size)?;
        let frame_index = self.frames_processed;
        let next_frame_count = frame_index
            .checked_add(1)
            .ok_or(DecodeError::FrameCounterOverflow)?;

        if log_probs.iter().all(|score| *score == NEG_INFINITY) {
            self.beam.clear();
            self.frames_processed = next_frame_count;
            return Ok(StepStats {
                frame_index,
                active_prefixes: 0,
                impossible_frame: true,
            });
        }

        let next_beam = self.advance(&log_probs)?;
        self.beam = next_beam;
        self.frames_processed = next_frame_count;
        Ok(StepStats {
            frame_index,
            active_prefixes: self.beam.len(),
            impossible_frame: false,
        })
    }

    /// Consumes frames sequentially; this is exactly equivalent to repeated
    /// calls to [`push_frame`](Self::push_frame).
    pub fn push_chunk(&mut self, frames: &[Vec<f64>]) -> Result<Vec<StepStats>, DecodeError> {
        frames.iter().map(|frame| self.push_frame(frame)).collect()
    }

    pub fn hypotheses(&self, n: usize) -> Vec<Hypothesis> {
        let mut hypotheses: Vec<_> = self
            .beam
            .iter()
            .filter_map(|(tokens, probability)| {
                let score = probability.total().ok()?;
                (score != NEG_INFINITY).then(|| Hypothesis {
                    tokens: tokens.clone(),
                    score,
                    blank_score: probability.blank,
                    nonblank_score: probability.nonblank,
                })
            })
            .collect();
        hypotheses.sort_by(|left, right| {
            right
                .score
                .total_cmp(&left.score)
                .then_with(|| left.tokens.cmp(&right.tokens))
        });
        hypotheses.truncate(n);
        hypotheses
    }

    pub fn active_prefixes(&self) -> usize {
        self.beam.len()
    }

    pub fn frames_processed(&self) -> usize {
        self.frames_processed
    }

    pub fn snapshot(&self) -> DecoderSnapshot {
        DecoderSnapshot {
            config: self.config.clone(),
            lexicon: self.lexicon.clone(),
            beam: self.beam.clone(),
            frames_processed: self.frames_processed,
        }
    }

    /// Replaces this decoder with a snapshot's exact configuration and state.
    pub fn restore(&mut self, snapshot: &DecoderSnapshot) -> Result<(), DecodeError> {
        validate_config(&snapshot.config)?;
        if let Some(lexicon) = &snapshot.lexicon {
            lexicon.validate(&snapshot.config)?;
        }
        self.config = snapshot.config.clone();
        self.lexicon = snapshot.lexicon.clone();
        self.beam = snapshot.beam.clone();
        self.frames_processed = snapshot.frames_processed;
        Ok(())
    }

    fn advance(
        &self,
        log_probs: &[f64],
    ) -> Result<BTreeMap<Vec<usize>, PrefixProbability>, DecodeError> {
        if self.beam.is_empty() {
            return Ok(BTreeMap::new());
        }

        let blank = self.config.blank_id;
        let blank_score = log_probs[blank];
        let nonblank_tokens = self.pruned_tokens(log_probs);
        let mut next = BTreeMap::new();

        for (prefix, probability) in &self.beam {
            let total = probability.total()?;
            if total == NEG_INFINITY {
                continue;
            }
            if blank_score != NEG_INFINITY {
                let candidate = checked_add(total, blank_score)?;
                add_blank(
                    &mut next,
                    prefix.clone(),
                    probability.lexicon_state,
                    candidate,
                )?;
            }

            for &(token, token_score) in &nonblank_tokens {
                if prefix.last() == Some(&token) {
                    // Repeating the last label without an intervening blank
                    // stays on the same collapsed prefix.
                    if probability.nonblank != NEG_INFINITY {
                        let candidate = checked_add(probability.nonblank, token_score)?;
                        add_nonblank(
                            &mut next,
                            prefix.clone(),
                            probability.lexicon_state,
                            candidate,
                        )?;
                    }
                    // A blank-separated copy is a new output token and may be
                    // extended only if the bounded prefix and lexicon allow it.
                    if probability.blank != NEG_INFINITY {
                        self.extend(
                            &mut next,
                            prefix,
                            probability.lexicon_state,
                            token,
                            checked_add(probability.blank, token_score)?,
                        )?;
                    }
                } else {
                    self.extend(
                        &mut next,
                        prefix,
                        probability.lexicon_state,
                        token,
                        checked_add(total, token_score)?,
                    )?;
                }
            }
        }

        let mut ranked = next
            .into_iter()
            .map(|(tokens, probability)| {
                let score = probability.total()?;
                Ok((tokens, probability, score))
            })
            .collect::<Result<Vec<_>, DecodeError>>()?;
        ranked.sort_by(
            |(left_tokens, _, left_score), (right_tokens, _, right_score)| match right_score
                .total_cmp(left_score)
            {
                Ordering::Equal => left_tokens.cmp(right_tokens),
                order => order,
            },
        );
        ranked.truncate(self.config.beam_width);
        Ok(ranked
            .into_iter()
            .map(|(tokens, probability, _)| (tokens, probability))
            .collect())
    }

    fn pruned_tokens(&self, log_probs: &[f64]) -> Vec<(usize, f64)> {
        let mut candidates: Vec<_> = log_probs
            .iter()
            .enumerate()
            .filter_map(|(token, &score)| {
                (token != self.config.blank_id && score != NEG_INFINITY).then_some((token, score))
            })
            .collect();
        candidates.sort_by(|left, right| {
            right
                .1
                .total_cmp(&left.1)
                .then_with(|| left.0.cmp(&right.0))
        });
        if let Some(limit) = self.config.token_prune {
            candidates.truncate(limit);
        }
        candidates
    }

    fn extend(
        &self,
        next: &mut BTreeMap<Vec<usize>, PrefixProbability>,
        prefix: &[usize],
        lexicon_state: usize,
        token: usize,
        mut score: f64,
    ) -> Result<(), DecodeError> {
        if prefix.len() >= self.config.max_prefix_len {
            return Ok(());
        }
        let next_state = if let Some(lexicon) = &self.lexicon {
            let Some((state, bonus)) = lexicon.transition(lexicon_state, token) else {
                return Ok(());
            };
            score = checked_add(score, bonus)?;
            state
        } else {
            0
        };
        let mut extended = prefix.to_vec();
        extended.push(token);
        add_nonblank(next, extended, next_state, score)
    }
}

fn validate_config(config: &DecoderConfig) -> Result<(), DecodeError> {
    if config.vocabulary_size == 0 {
        return Err(DecodeError::InvalidConfiguration(
            "vocabulary_size must be positive",
        ));
    }
    if config.blank_id >= config.vocabulary_size {
        return Err(DecodeError::InvalidConfiguration(
            "blank_id must be inside the vocabulary",
        ));
    }
    if config.beam_width == 0 {
        return Err(DecodeError::InvalidConfiguration(
            "beam_width must be positive",
        ));
    }
    Ok(())
}

fn normalize_logits(logits: &[f64], vocabulary_size: usize) -> Result<Vec<f64>, DecodeError> {
    if logits.len() != vocabulary_size {
        return Err(DecodeError::FrameWidth {
            expected: vocabulary_size,
            actual: logits.len(),
        });
    }
    for (token, value) in logits.iter().enumerate() {
        if value.is_nan() {
            return Err(DecodeError::InvalidLogit {
                token,
                kind: "NaN is not a valid logit",
            });
        }
        if *value == f64::INFINITY {
            return Err(DecodeError::InvalidLogit {
                token,
                kind: "positive infinity is not a valid logit",
            });
        }
    }
    let maximum = logits.iter().copied().fold(NEG_INFINITY, f64::max);
    if maximum == NEG_INFINITY {
        return Ok(vec![NEG_INFINITY; vocabulary_size]);
    }
    let sum: f64 = logits.iter().map(|value| (value - maximum).exp()).sum();
    let normalizer = sum.ln();
    Ok(logits
        .iter()
        .map(|value| {
            if *value == NEG_INFINITY {
                NEG_INFINITY
            } else {
                value - maximum - normalizer
            }
        })
        .collect())
}

fn checked_add(left: f64, right: f64) -> Result<f64, DecodeError> {
    if left == NEG_INFINITY || right == NEG_INFINITY {
        return Ok(NEG_INFINITY);
    }
    let sum = left + right;
    if sum.is_finite() {
        Ok(sum)
    } else {
        Err(DecodeError::ScoreOverflow)
    }
}

fn log_add(left: f64, right: f64) -> Result<f64, DecodeError> {
    if left == NEG_INFINITY {
        return Ok(right);
    }
    if right == NEG_INFINITY {
        return Ok(left);
    }
    let (maximum, minimum) = if left >= right {
        (left, right)
    } else {
        (right, left)
    };
    let result = maximum + (minimum - maximum).exp().ln_1p();
    if result.is_finite() {
        Ok(result)
    } else {
        Err(DecodeError::ScoreOverflow)
    }
}

fn add_blank(
    beam: &mut BTreeMap<Vec<usize>, PrefixProbability>,
    prefix: Vec<usize>,
    lexicon_state: usize,
    score: f64,
) -> Result<(), DecodeError> {
    if score == NEG_INFINITY {
        return Ok(());
    }
    let probability = beam
        .entry(prefix)
        .or_insert_with(|| PrefixProbability::empty(lexicon_state));
    probability.blank = log_add(probability.blank, score)?;
    Ok(())
}

fn add_nonblank(
    beam: &mut BTreeMap<Vec<usize>, PrefixProbability>,
    prefix: Vec<usize>,
    lexicon_state: usize,
    score: f64,
) -> Result<(), DecodeError> {
    if score == NEG_INFINITY {
        return Ok(());
    }
    let probability = beam
        .entry(prefix)
        .or_insert_with(|| PrefixProbability::empty(lexicon_state));
    probability.nonblank = log_add(probability.nonblank, score)?;
    Ok(())
}
