//! Straightforward full-sort f64 reference implementation used by `verify`.
//!
//! This intentionally does not reuse the production sampler's selection or
//! normalization routines. Keeping the reference simple makes it useful for
//! checking optimized paths and edge cases.

use crate::{History, SamplingError, SamplingParams, TokenProbability};
use std::cmp::Ordering;

/// Computes the filtered distribution using an independent full-sort path.
pub fn distribution(
    logits: &[f32],
    params: SamplingParams,
    history: History<'_>,
) -> Result<Vec<TokenProbability>, SamplingError> {
    validate_params(params)?;

    let vocab_size = logits.len();
    let mut history_counts = vec![0_u32; vocab_size];
    for &(token_id, count) in history.counts {
        if token_id >= vocab_size {
            return Err(SamplingError::HistoryTokenOutOfRange {
                token_id,
                vocab_size,
            });
        }
        history_counts[token_id] = history_counts[token_id].saturating_add(count);
    }

    let mut banned = vec![false; vocab_size];
    for &token_id in history.banned {
        if token_id >= vocab_size {
            return Err(SamplingError::HistoryTokenOutOfRange {
                token_id,
                vocab_size,
            });
        }
        banned[token_id] = true;
    }

    let mut scored = Vec::with_capacity(vocab_size);
    for (token_id, &logit) in logits.iter().enumerate() {
        if banned[token_id] || logit.is_nan() || logit == f32::NEG_INFINITY {
            continue;
        }

        let mut score = f64::from(logit);
        let count = history_counts[token_id];
        if count > 0 {
            if score > 0.0 {
                score /= params.repetition_penalty;
            } else {
                score *= params.repetition_penalty;
            }
            score -= params.presence_penalty;
            score -= params.frequency_penalty * f64::from(count);
        }

        if score.is_nan() {
            continue;
        }
        scored.push((token_id, score));
    }

    scored.retain(|(_, score)| !score.is_nan() && *score != f64::NEG_INFINITY);
    if params.temperature == 0.0 {
        return greedy_distribution(scored, params.top_k);
    }

    for (_, score) in &mut scored {
        *score /= params.temperature;
    }
    let has_positive_infinity = scored.iter().any(|(_, score)| *score == f64::INFINITY);
    scored.retain(|(_, score)| {
        !score.is_nan()
            && *score != f64::NEG_INFINITY
            && (!has_positive_infinity || *score == f64::INFINITY)
    });

    scored.sort_by(|(left_id, left_score), (right_id, right_score)| {
        right_score
            .partial_cmp(left_score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| left_id.cmp(right_id))
    });

    if let Some(top_k) = params.top_k {
        scored.truncate(top_k);
    }
    if scored.is_empty() {
        return Err(SamplingError::EmptySupport);
    }

    if let Some(top_p) = params.top_p {
        truncate_nucleus(&mut scored, top_p);
    }
    if let Some(min_p) = params.min_p {
        truncate_min_p(&mut scored, min_p);
    }
    if scored.is_empty() {
        return Err(SamplingError::EmptySupport);
    }

    let weights = weights_for(&scored);
    let total = compensated_sum(&weights);
    if !total.is_finite() || total <= 0.0 {
        return Err(SamplingError::EmptySupport);
    }

    Ok(scored
        .into_iter()
        .zip(weights)
        .map(|((token_id, _), weight)| TokenProbability {
            token_id,
            probability: weight / total,
        })
        .collect())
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
        .is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value))
    {
        return Err(SamplingError::InvalidMinP);
    }
    Ok(())
}

fn greedy_distribution(
    mut scored: Vec<(usize, f64)>,
    top_k: Option<usize>,
) -> Result<Vec<TokenProbability>, SamplingError> {
    if top_k == Some(0) {
        return Err(SamplingError::EmptySupport);
    }
    if scored.is_empty() {
        return Err(SamplingError::EmptySupport);
    }

    let maximum = scored
        .iter()
        .map(|(_, score)| *score)
        .max_by(|left, right| left.partial_cmp(right).unwrap_or(Ordering::Equal))
        .ok_or(SamplingError::EmptySupport)?;
    let token_id = scored
        .drain(..)
        .filter(|(_, score)| *score == maximum)
        .map(|(token_id, _)| token_id)
        .min()
        .ok_or(SamplingError::EmptySupport)?;
    Ok(vec![TokenProbability {
        token_id,
        probability: 1.0,
    }])
}

fn truncate_nucleus(scored: &mut Vec<(usize, f64)>, top_p: f64) {
    if scored.len() <= 1 || top_p == 1.0 {
        return;
    }

    let weights = weights_for(scored);
    let total = compensated_sum(&weights);
    let target = top_p * total;
    let mut cumulative = 0.0;
    let mut retained = 0;
    for weight in weights {
        cumulative += weight;
        retained += 1;
        if cumulative >= target {
            break;
        }
    }
    scored.truncate(retained.max(1));
}

fn truncate_min_p(scored: &mut Vec<(usize, f64)>, min_p: f64) {
    if scored.len() <= 1 || min_p == 0.0 {
        return;
    }

    let maximum = scored[0].1;
    scored.retain(|(_, score)| {
        if maximum == f64::INFINITY {
            *score == f64::INFINITY
        } else {
            (*score - maximum).exp() >= min_p
        }
    });
}

fn weights_for(scored: &[(usize, f64)]) -> Vec<f64> {
    let maximum = scored
        .iter()
        .map(|(_, score)| *score)
        .max_by(f64::total_cmp)
        .unwrap_or(f64::NEG_INFINITY);
    if maximum == f64::INFINITY {
        return scored
            .iter()
            .map(|(_, score)| if *score == f64::INFINITY { 1.0 } else { 0.0 })
            .collect();
    }

    scored
        .iter()
        .map(|(_, score)| (*score - maximum).exp())
        .collect()
}

fn compensated_sum(values: &[f64]) -> f64 {
    let mut sum = 0.0;
    let mut compensation = 0.0;
    for &value in values {
        let corrected = value - compensation;
        let next = sum + corrected;
        compensation = (next - sum) - corrected;
        sum = next;
    }
    sum
}
