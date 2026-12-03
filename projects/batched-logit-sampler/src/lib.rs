//! A reusable CPU token-sampling kernel with explicit filtering semantics.

pub mod oracle;
pub mod rng;

use std::cmp::Ordering;
use std::fmt;

/// Sampling controls. Transformations apply repetition, presence, and frequency
/// penalties before temperature scaling, then top-k, top-p, and min-p filters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SamplingParams {
    pub temperature: f64,
    pub repetition_penalty: f64,
    pub presence_penalty: f64,
    pub frequency_penalty: f64,
    pub top_k: Option<usize>,
    pub top_p: Option<f64>,
    pub min_p: Option<f64>,
}

impl Default for SamplingParams {
    fn default() -> Self {
        Self {
            temperature: 1.0,
            repetition_penalty: 1.0,
            presence_penalty: 0.0,
            frequency_penalty: 0.0,
            top_k: None,
            top_p: None,
            min_p: None,
        }
    }
}

/// Sparse occurrence counts and token bans for one sequence.
#[derive(Clone, Copy, Debug, Default)]
pub struct History<'a> {
    pub counts: &'a [(usize, u32)],
    pub banned: &'a [usize],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TokenProbability {
    pub token_id: usize,
    pub probability: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SamplingError {
    InvalidTemperature,
    InvalidRepetitionPenalty,
    InvalidPresencePenalty,
    InvalidFrequencyPenalty,
    InvalidTopP,
    InvalidMinP,
    HistoryTokenOutOfRange { token_id: usize, vocab_size: usize },
    EmptySupport,
}

impl fmt::Display for SamplingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTemperature => {
                write!(formatter, "temperature must be finite and nonnegative")
            }
            Self::InvalidRepetitionPenalty => {
                write!(formatter, "repetition penalty must be finite and positive")
            }
            Self::InvalidPresencePenalty => write!(formatter, "presence penalty must be finite"),
            Self::InvalidFrequencyPenalty => write!(formatter, "frequency penalty must be finite"),
            Self::InvalidTopP => write!(formatter, "top-p must be in (0, 1]"),
            Self::InvalidMinP => write!(formatter, "min-p must be in [0, 1]"),
            Self::HistoryTokenOutOfRange {
                token_id,
                vocab_size,
            } => {
                write!(
                    formatter,
                    "history token {token_id} is outside vocabulary of size {vocab_size}"
                )
            }
            Self::EmptySupport => write!(formatter, "sampling support is empty"),
        }
    }
}

impl std::error::Error for SamplingError {}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    token_id: usize,
    score: f64,
}

/// Per-worker reusable storage. Its allocation counter counts capacity growth
/// events across all four scratch vectors.
#[derive(Debug, Default)]
pub struct Scratch {
    scores: Vec<f64>,
    history_counts: Vec<u32>,
    candidates: Vec<Candidate>,
    support: Vec<TokenProbability>,
    allocation_events: u64,
}

impl Scratch {
    pub fn allocation_events(&self) -> u64 {
        self.allocation_events
    }
}

/// Build a normalized distribution in reusable scratch memory.
///
/// NaN and negative-infinity logits are excluded. Positive-infinity logits
/// share probability uniformly after the filters. At temperature zero, the
/// lowest token ID among the highest-scoring valid logits is returned as a
/// point mass. A zero top-k produces empty support.
pub fn distribution<'a>(
    logits: &[f32],
    params: SamplingParams,
    history: History<'_>,
    scratch: &'a mut Scratch,
) -> Result<&'a [TokenProbability], SamplingError> {
    validate_params(params)?;
    let vocab_size = logits.len();

    for &(token_id, _) in history.counts {
        validate_token(token_id, vocab_size)?;
    }
    for &token_id in history.banned {
        validate_token(token_id, vocab_size)?;
    }
    if vocab_size == 0 || params.top_k == Some(0) {
        return Err(SamplingError::EmptySupport);
    }

    resize_with_count(
        &mut scratch.scores,
        vocab_size,
        f64::NEG_INFINITY,
        &mut scratch.allocation_events,
    );
    resize_with_count(
        &mut scratch.history_counts,
        vocab_size,
        0,
        &mut scratch.allocation_events,
    );
    scratch.candidates.clear();
    scratch.support.clear();
    ensure_capacity(
        &mut scratch.candidates,
        vocab_size,
        &mut scratch.allocation_events,
    );
    ensure_capacity(
        &mut scratch.support,
        vocab_size,
        &mut scratch.allocation_events,
    );

    for (score, &logit) in scratch.scores.iter_mut().zip(logits) {
        let value = f64::from(logit);
        *score = if value.is_nan() {
            f64::NEG_INFINITY
        } else {
            value
        };
    }

    for &(token_id, count) in history.counts {
        scratch.history_counts[token_id] = scratch.history_counts[token_id].saturating_add(count);
    }

    for (token_id, &count) in scratch.history_counts.iter().enumerate() {
        if count == 0 {
            continue;
        }
        let score = &mut scratch.scores[token_id];
        if *score > 0.0 {
            *score /= params.repetition_penalty;
        } else {
            *score *= params.repetition_penalty;
        }
        *score -= params.presence_penalty;
        *score -= params.frequency_penalty * f64::from(count);
        if score.is_nan() {
            *score = f64::NEG_INFINITY;
        }
    }

    for &token_id in history.banned {
        scratch.scores[token_id] = f64::NEG_INFINITY;
    }

    let temperature = params.temperature;
    if temperature == 0.0 {
        return greedy_distribution(params, scratch);
    }
    for score in &mut scratch.scores {
        *score /= temperature;
        if score.is_nan() {
            *score = f64::NEG_INFINITY;
        }
    }

    let has_positive_infinity = scratch.scores.contains(&f64::INFINITY);
    for (token_id, &score) in scratch.scores.iter().enumerate() {
        if (has_positive_infinity && score == f64::INFINITY)
            || (!has_positive_infinity && score.is_finite())
        {
            scratch.candidates.push(Candidate { token_id, score });
        }
    }
    if scratch.candidates.is_empty() {
        return Err(SamplingError::EmptySupport);
    }

    if let Some(top_k) = params.top_k {
        if top_k < scratch.candidates.len() {
            scratch
                .candidates
                .select_nth_unstable_by(top_k, compare_candidates);
            scratch.candidates.truncate(top_k);
        }
    }
    scratch.candidates.sort_unstable_by(compare_candidates);

    if let Some(top_p) = params.top_p {
        let maximum = scratch.candidates[0].score;
        let total_weight = candidate_weight_sum(&scratch.candidates, maximum);
        let target_weight = top_p * total_weight;
        let mut cumulative = 0.0;
        let mut keep = 0;
        for candidate in &scratch.candidates {
            let weight = candidate_weight(candidate, maximum);
            cumulative += weight;
            keep += 1;
            if cumulative >= target_weight {
                break;
            }
        }
        scratch.candidates.truncate(keep.max(1));
    }

    if let Some(min_p) = params.min_p {
        if min_p > 0.0 {
            let maximum = scratch.candidates[0].score;
            scratch.candidates.retain(|candidate| {
                if maximum == f64::INFINITY {
                    candidate.score == f64::INFINITY
                } else {
                    (candidate.score - maximum).exp() >= min_p
                }
            });
        }
    }
    if scratch.candidates.is_empty() {
        return Err(SamplingError::EmptySupport);
    }

    normalize_candidates(scratch);
    Ok(&scratch.support)
}

/// Select from a prepared distribution using a uniform value in [0, 1).
pub fn sample_prepared(
    probabilities: &[TokenProbability],
    uniform: f64,
) -> Option<&TokenProbability> {
    if probabilities.is_empty() || !uniform.is_finite() || !(0.0..1.0).contains(&uniform) {
        return None;
    }
    let mut cumulative = 0.0;
    for probability in probabilities {
        cumulative += probability.probability;
        if uniform < cumulative {
            return Some(probability);
        }
    }
    probabilities.last()
}

fn validate_params(params: SamplingParams) -> Result<(), SamplingError> {
    if !params.temperature.is_finite() || params.temperature < 0.0 {
        return Err(SamplingError::InvalidTemperature);
    }
    if !params.repetition_penalty.is_finite() || params.repetition_penalty <= 0.0 {
        return Err(SamplingError::InvalidRepetitionPenalty);
    }
    if !params.presence_penalty.is_finite() {
        return Err(SamplingError::InvalidPresencePenalty);
    }
    if !params.frequency_penalty.is_finite() {
        return Err(SamplingError::InvalidFrequencyPenalty);
    }
    if params
        .top_p
        .is_some_and(|value| !value.is_finite() || value <= 0.0 || value > 1.0)
    {
        return Err(SamplingError::InvalidTopP);
    }
    if params
        .min_p
        .is_some_and(|value| !value.is_finite() || value < 0.0 || value > 1.0)
    {
        return Err(SamplingError::InvalidMinP);
    }
    Ok(())
}

fn validate_token(token_id: usize, vocab_size: usize) -> Result<(), SamplingError> {
    if token_id >= vocab_size {
        return Err(SamplingError::HistoryTokenOutOfRange {
            token_id,
            vocab_size,
        });
    }
    Ok(())
}

fn resize_with_count<T: Clone>(
    vector: &mut Vec<T>,
    length: usize,
    value: T,
    allocation_events: &mut u64,
) {
    vector.clear();
    if vector.capacity() < length {
        let old_capacity = vector.capacity();
        vector.reserve(length);
        if vector.capacity() > old_capacity {
            *allocation_events += 1;
        }
    }
    vector.resize(length, value);
}

fn ensure_capacity<T>(vector: &mut Vec<T>, capacity: usize, allocation_events: &mut u64) {
    if vector.capacity() < capacity {
        let old_capacity = vector.capacity();
        vector.reserve(capacity);
        if vector.capacity() > old_capacity {
            *allocation_events += 1;
        }
    }
}

fn compare_candidates(left: &Candidate, right: &Candidate) -> Ordering {
    right
        .score
        .total_cmp(&left.score)
        .then_with(|| left.token_id.cmp(&right.token_id))
}

fn greedy_distribution(
    params: SamplingParams,
    scratch: &mut Scratch,
) -> Result<&[TokenProbability], SamplingError> {
    let best = scratch
        .scores
        .iter()
        .enumerate()
        .filter(|(_, score)| !score.is_nan() && **score != f64::NEG_INFINITY)
        .max_by(|(left_id, left), (right_id, right)| {
            left.total_cmp(right).then_with(|| right_id.cmp(left_id))
        })
        .map(|(token_id, &score)| Candidate { token_id, score })
        .ok_or(SamplingError::EmptySupport)?;
    if params.top_k == Some(0) {
        return Err(SamplingError::EmptySupport);
    }
    scratch.candidates.clear();
    scratch.candidates.push(best);
    scratch.support.clear();
    scratch.support.push(TokenProbability {
        token_id: best.token_id,
        probability: 1.0,
    });
    Ok(&scratch.support)
}

fn candidate_weight(candidate: &Candidate, maximum: f64) -> f64 {
    if maximum == f64::INFINITY {
        1.0
    } else {
        (candidate.score - maximum).exp()
    }
}

fn candidate_weight_sum(candidates: &[Candidate], maximum: f64) -> f64 {
    let mut sum = 0.0;
    let mut compensation = 0.0;
    for candidate in candidates {
        let adjusted = candidate_weight(candidate, maximum) - compensation;
        let next_sum = sum + adjusted;
        compensation = (next_sum - sum) - adjusted;
        sum = next_sum;
    }
    sum
}

fn normalize_candidates(scratch: &mut Scratch) {
    let maximum = scratch.candidates[0].score;
    let mut sum = 0.0;
    let mut compensation = 0.0;
    for candidate in &scratch.candidates {
        let weight = candidate_weight(candidate, maximum);
        let adjusted = weight - compensation;
        let next_sum = sum + adjusted;
        compensation = (next_sum - sum) - adjusted;
        sum = next_sum;
    }
    for candidate in &scratch.candidates {
        let weight = candidate_weight(candidate, maximum);
        scratch.support.push(TokenProbability {
            token_id: candidate.token_id,
            probability: weight / sum,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtering_penalties_and_sparse_history_are_ordered() {
        let logits = [2.0, 1.0, 0.0, -1.0];
        let counts = [(0, 2), (1, 1)];
        let banned = [3];
        let params = SamplingParams {
            repetition_penalty: 2.0,
            presence_penalty: 0.25,
            frequency_penalty: 0.5,
            top_k: Some(2),
            min_p: Some(0.8),
            ..SamplingParams::default()
        };
        let mut scratch = Scratch::default();
        let actual = distribution(
            &logits,
            params,
            History {
                counts: &counts,
                banned: &banned,
            },
            &mut scratch,
        )
        .unwrap();
        assert_eq!(
            actual.iter().map(|item| item.token_id).collect::<Vec<_>>(),
            [2]
        );
        assert!((actual.iter().map(|item| item.probability).sum::<f64>() - 1.0).abs() < 1e-14);
    }

    #[test]
    fn special_floats_and_empty_support_are_explicit() {
        let mut scratch = Scratch::default();
        let actual = distribution(
            &[f32::INFINITY, 3.0, f32::INFINITY, f32::NAN],
            SamplingParams::default(),
            History::default(),
            &mut scratch,
        )
        .unwrap();
        assert_eq!(
            actual,
            [
                TokenProbability {
                    token_id: 0,
                    probability: 0.5
                },
                TokenProbability {
                    token_id: 2,
                    probability: 0.5
                },
            ]
        );
        assert_eq!(
            distribution(
                &[f32::NEG_INFINITY, f32::NAN],
                SamplingParams::default(),
                History::default(),
                &mut scratch
            ),
            Err(SamplingError::EmptySupport)
        );
    }

    #[test]
    fn top_k_ties_and_zero_temperature_choose_lowest_token_id() {
        let logits = [3.0, 3.0, 2.0];
        let mut scratch = Scratch::default();
        let tied_top_k = distribution(
            &logits,
            SamplingParams {
                top_k: Some(1),
                ..SamplingParams::default()
            },
            History::default(),
            &mut scratch,
        )
        .unwrap();
        assert_eq!(tied_top_k[0].token_id, 0);

        let greedy = distribution(
            &logits,
            SamplingParams {
                temperature: 0.0,
                ..SamplingParams::default()
            },
            History::default(),
            &mut scratch,
        )
        .unwrap();
        assert_eq!(
            greedy,
            [TokenProbability {
                token_id: 0,
                probability: 1.0
            }]
        );
    }

    #[test]
    fn scratch_capacity_is_reused() {
        let mut scratch = Scratch::default();
        for _ in 0..2 {
            distribution(
                &[1.0, 0.0, -1.0],
                SamplingParams::default(),
                History::default(),
                &mut scratch,
            )
            .unwrap();
        }
        let events = scratch.allocation_events();
        distribution(
            &[1.0, 0.0, -1.0],
            SamplingParams::default(),
            History::default(),
            &mut scratch,
        )
        .unwrap();
        assert_eq!(scratch.allocation_events(), events);
    }
}
