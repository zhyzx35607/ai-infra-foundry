use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt;
use std::marker::PhantomData;

pub const MAX_VOCAB_SIZE: usize = 65_536;
pub const MAX_DRAFT_LEN: usize = 256;
pub const MAX_JSONL_RECORD_BYTES: usize = 16 * 1024 * 1024;
const LOG_NORMALIZATION_TOLERANCE: f64 = 1e-3;
const RNG_ZERO_SEED: u64 = 0x9e37_79b9_7f4a_7c15;
const RNG_MULTIPLIER: u64 = 2_685_821_657_736_338_717;
const UNIT_53_SCALE: f64 = 1.0 / ((1_u64 << 53) as f64);

/// One proposal and its full draft-model log-probability vector.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DraftProposal {
    pub token: u32,
    #[serde(deserialize_with = "deserialize_log_probs")]
    pub log_probs: Vec<Option<f64>>,
}

/// One bounded speculative-decoding block, suitable for one JSONL record.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    pub vocab_size: usize,
    pub eos_token: u32,
    pub seed: u64,
    #[serde(deserialize_with = "deserialize_draft")]
    pub draft: Vec<DraftProposal>,
    #[serde(deserialize_with = "deserialize_verifier")]
    pub verifier: Vec<Vec<Option<f64>>>,
}

/// Error from the bounded JSONL block parser.
#[derive(Debug)]
pub enum BlockParseError {
    RecordTooLarge,
    Json(serde_json::Error),
}

impl fmt::Display for BlockParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RecordTooLarge => write!(
                formatter,
                "JSONL record exceeds {MAX_JSONL_RECORD_BYTES} bytes"
            ),
            Self::Json(error) => write!(
                formatter,
                "invalid speculative-decoding JSON record: {error}"
            ),
        }
    }
}

impl std::error::Error for BlockParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::RecordTooLarge => None,
            Self::Json(error) => Some(error),
        }
    }
}

/// Parses a bounded JSONL record while limiting sequence allocation during deserialization.
pub fn parse_json_line(bytes: &[u8]) -> Result<Block, BlockParseError> {
    if bytes.len() > MAX_JSONL_RECORD_BYTES {
        return Err(BlockParseError::RecordTooLarge);
    }
    serde_json::from_slice(bytes).map_err(BlockParseError::Json)
}

struct LimitedVec<T, const LIMIT: usize>(Vec<T>);

impl<'de, T, const LIMIT: usize> Deserialize<'de> for LimitedVec<T, LIMIT>
where
    T: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct LimitedVecVisitor<T, const LIMIT: usize>(PhantomData<T>);

        impl<'de, T, const LIMIT: usize> Visitor<'de> for LimitedVecVisitor<T, LIMIT>
        where
            T: Deserialize<'de>,
        {
            type Value = LimitedVec<T, LIMIT>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, "a sequence with at most {LIMIT} items")
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let capacity = sequence.size_hint().unwrap_or(0).min(LIMIT);
                let mut values = Vec::with_capacity(capacity);
                while let Some(value) = sequence.next_element()? {
                    if values.len() == LIMIT {
                        return Err(de::Error::invalid_length(LIMIT + 1, &self));
                    }
                    values.push(value);
                }
                Ok(LimitedVec(values))
            }
        }

        deserializer.deserialize_seq(LimitedVecVisitor::<T, LIMIT>(PhantomData))
    }
}

fn deserialize_log_probs<'de, D>(deserializer: D) -> Result<Vec<Option<f64>>, D::Error>
where
    D: Deserializer<'de>,
{
    LimitedVec::<Option<f64>, MAX_VOCAB_SIZE>::deserialize(deserializer).map(|values| values.0)
}

fn deserialize_draft<'de, D>(deserializer: D) -> Result<Vec<DraftProposal>, D::Error>
where
    D: Deserializer<'de>,
{
    LimitedVec::<DraftProposal, MAX_DRAFT_LEN>::deserialize(deserializer).map(|values| values.0)
}

fn deserialize_verifier<'de, D>(deserializer: D) -> Result<Vec<Vec<Option<f64>>>, D::Error>
where
    D: Deserializer<'de>,
{
    LimitedVec::<LimitedVec<Option<f64>, MAX_VOCAB_SIZE>, { MAX_DRAFT_LEN + 1 }>::deserialize(
        deserializer,
    )
    .map(|values| values.0.into_iter().map(|row| row.0).collect())
}

/// Summary returned after processing a block.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BlockResult {
    pub tokens: Vec<u32>,
    pub accepted_length: usize,
    pub rejection_position: Option<usize>,
    pub fallback_used: bool,
    pub bonus_token: Option<u32>,
    pub stopped_on_eos: bool,
    pub acceptance_probability_mean: f64,
    pub draft_entropy_mean: f64,
    pub verifier_entropy_mean: f64,
    pub residual_mass: f64,
    pub seed: u64,
}

/// Validation or numerical failure while processing an input block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpeculativeError {
    InvalidVocabularySize,
    InvalidEosToken,
    InvalidDraftLength,
    InvalidVerifierLength,
    TokenOutOfRange {
        position: usize,
    },
    EosBeforeBlockEnd {
        position: usize,
    },
    VectorLength {
        position: usize,
        source: &'static str,
    },
    InvalidLogProbability {
        position: usize,
        source: &'static str,
    },
    UnnormalizedDistribution {
        position: usize,
        source: &'static str,
    },
    ZeroProbabilityProposal {
        position: usize,
    },
    EmptyResidual {
        position: usize,
    },
}

impl fmt::Display for SpeculativeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidVocabularySize => write!(formatter, "vocab_size must be in 1..={MAX_VOCAB_SIZE}"),
            Self::InvalidEosToken => write!(formatter, "eos_token is outside the vocabulary"),
            Self::InvalidDraftLength => write!(formatter, "draft length must be in 1..={MAX_DRAFT_LEN}"),
            Self::InvalidVerifierLength => write!(formatter, "verifier must contain one distribution per draft token and at most one bonus distribution"),
            Self::TokenOutOfRange { position } => write!(formatter, "draft token at position {position} is outside the vocabulary"),
            Self::EosBeforeBlockEnd { position } => write!(formatter, "EOS draft token at position {position} is not the last proposal"),
            Self::VectorLength { position, source } => write!(formatter, "{source} vector at position {position} has the wrong vocabulary length"),
            Self::InvalidLogProbability { position, source } => write!(formatter, "{source} distribution at position {position} contains an invalid log probability"),
            Self::UnnormalizedDistribution { position, source } => write!(formatter, "{source} distribution at position {position} is not normalized within tolerance"),
            Self::ZeroProbabilityProposal { position } => write!(formatter, "draft proposal at position {position} has zero draft probability"),
            Self::EmptyResidual { position } => write!(formatter, "rejection at position {position} produced an empty residual distribution"),
        }
    }
}

impl std::error::Error for SpeculativeError {}

/// Processes one validated block with seeded rejection sampling.
pub fn speculate(block: &Block) -> Result<BlockResult, SpeculativeError> {
    validate_header(block)?;
    let draft_distributions = block
        .draft
        .iter()
        .enumerate()
        .map(|(position, proposal)| {
            normalize_log_probs(&proposal.log_probs, block.vocab_size, position, "draft")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let verifier_distributions = block
        .verifier
        .iter()
        .enumerate()
        .map(|(position, distribution)| {
            normalize_log_probs(distribution, block.vocab_size, position, "verifier")
        })
        .collect::<Result<Vec<_>, _>>()?;

    for (position, proposal) in block.draft.iter().enumerate() {
        if proposal.token as usize >= block.vocab_size {
            return Err(SpeculativeError::TokenOutOfRange { position });
        }
        if proposal.token == block.eos_token && position + 1 != block.draft.len() {
            return Err(SpeculativeError::EosBeforeBlockEnd { position });
        }
        if draft_distributions[position][proposal.token as usize].is_none() {
            return Err(SpeculativeError::ZeroProbabilityProposal { position });
        }
    }

    let mut rng = SeededRng::new(block.seed);
    let mut tokens = Vec::with_capacity(block.draft.len() + 1);
    let mut accepted_length = 0;
    let mut acceptance_probability_sum = 0.0;
    let mut draft_entropy_sum = 0.0;
    let mut verifier_entropy_sum = 0.0;
    let mut visited = 0;
    let mut rejection_position = None;
    let mut fallback_used = false;
    let mut bonus_token = None;
    let mut stopped_on_eos = false;
    let mut residual_mass = 0.0;

    for position in 0..block.draft.len() {
        let proposal = &block.draft[position];
        let draft_log_probs = &draft_distributions[position];
        let verifier_log_probs = &verifier_distributions[position];
        let token_index = proposal.token as usize;
        let draft_log_probability =
            draft_log_probs[token_index].expect("proposal probability validated");
        let verifier_log_probability = verifier_log_probs[token_index];
        let acceptance_probability =
            acceptance_probability(verifier_log_probability, draft_log_probability);

        acceptance_probability_sum += acceptance_probability;
        draft_entropy_sum += entropy(draft_log_probs);
        verifier_entropy_sum += entropy(verifier_log_probs);
        visited += 1;

        // Consume one acceptance draw per visited proposal for cross-language replay.
        let draw = rng.unit_f64();
        if draw < acceptance_probability {
            tokens.push(proposal.token);
            accepted_length += 1;
            if proposal.token == block.eos_token {
                stopped_on_eos = true;
                break;
            }
            continue;
        }

        let residual = residual_log_probs(verifier_log_probs, draft_log_probs);
        let log_mass =
            log_sum_exp(&residual).ok_or(SpeculativeError::EmptyResidual { position })?;
        residual_mass = log_mass.exp();
        let fallback = sample_log_weights(&residual, log_mass, rng.unit_f64())
            .ok_or(SpeculativeError::EmptyResidual { position })? as u32;
        tokens.push(fallback);
        rejection_position = Some(position);
        fallback_used = true;
        stopped_on_eos = fallback == block.eos_token;
        break;
    }

    if rejection_position.is_none() && !stopped_on_eos && block.verifier.len() > block.draft.len() {
        let bonus_distribution = &verifier_distributions[block.draft.len()];
        let log_mass = log_sum_exp(bonus_distribution).expect("validated distribution has mass");
        let bonus = sample_log_weights(bonus_distribution, log_mass, rng.unit_f64())
            .expect("validated distribution has support") as u32;
        tokens.push(bonus);
        bonus_token = Some(bonus);
        stopped_on_eos = bonus == block.eos_token;
    }

    let divisor = visited as f64;
    Ok(BlockResult {
        tokens,
        accepted_length,
        rejection_position,
        fallback_used,
        bonus_token,
        stopped_on_eos,
        acceptance_probability_mean: acceptance_probability_sum / divisor,
        draft_entropy_mean: draft_entropy_sum / divisor,
        verifier_entropy_mean: verifier_entropy_sum / divisor,
        residual_mass,
        seed: block.seed,
    })
}

fn validate_header(block: &Block) -> Result<(), SpeculativeError> {
    if block.vocab_size == 0 || block.vocab_size > MAX_VOCAB_SIZE {
        return Err(SpeculativeError::InvalidVocabularySize);
    }
    if block.eos_token as usize >= block.vocab_size {
        return Err(SpeculativeError::InvalidEosToken);
    }
    if block.draft.is_empty() || block.draft.len() > MAX_DRAFT_LEN {
        return Err(SpeculativeError::InvalidDraftLength);
    }
    if block.verifier.len() != block.draft.len() && block.verifier.len() != block.draft.len() + 1 {
        return Err(SpeculativeError::InvalidVerifierLength);
    }
    Ok(())
}

fn normalize_log_probs(
    values: &[Option<f64>],
    vocab_size: usize,
    position: usize,
    source: &'static str,
) -> Result<Vec<Option<f64>>, SpeculativeError> {
    if values.len() != vocab_size {
        return Err(SpeculativeError::VectorLength { position, source });
    }
    for value in values.iter().flatten() {
        if !value.is_finite() || *value > 0.0 {
            return Err(SpeculativeError::InvalidLogProbability { position, source });
        }
    }
    let log_normalizer =
        log_sum_exp(values).ok_or(SpeculativeError::InvalidLogProbability { position, source })?;
    if log_normalizer.abs() > LOG_NORMALIZATION_TOLERANCE {
        return Err(SpeculativeError::UnnormalizedDistribution { position, source });
    }
    Ok(values
        .iter()
        .map(|value| value.map(|log_probability| log_probability - log_normalizer))
        .collect())
}

fn acceptance_probability(verifier: Option<f64>, draft: f64) -> f64 {
    match verifier {
        None => 0.0,
        Some(verifier_log_probability) if verifier_log_probability >= draft => 1.0,
        Some(verifier_log_probability) => (verifier_log_probability - draft).exp(),
    }
}

fn residual_log_probs(verifier: &[Option<f64>], draft: &[Option<f64>]) -> Vec<Option<f64>> {
    verifier
        .iter()
        .zip(draft)
        .map(|(verifier_log_probability, draft_log_probability)| {
            match (*verifier_log_probability, *draft_log_probability) {
                (Some(verifier_log_probability), None) => Some(verifier_log_probability),
                (Some(verifier_log_probability), Some(draft_log_probability))
                    if verifier_log_probability > draft_log_probability =>
                {
                    let difference = draft_log_probability - verifier_log_probability;
                    Some(verifier_log_probability + (-difference.exp_m1()).ln())
                }
                _ => None,
            }
        })
        .collect()
}

fn entropy(log_probs: &[Option<f64>]) -> f64 {
    log_probs
        .iter()
        .flatten()
        .map(|log_probability| -log_probability.exp() * log_probability)
        .sum()
}

fn log_sum_exp(values: &[Option<f64>]) -> Option<f64> {
    let maximum = values.iter().flatten().copied().reduce(f64::max)?;
    let scaled_sum: f64 = values
        .iter()
        .flatten()
        .map(|value| (value - maximum).exp())
        .sum();
    Some(maximum + scaled_sum.ln())
}

fn sample_log_weights(log_weights: &[Option<f64>], log_mass: f64, draw: f64) -> Option<usize> {
    let mut cumulative = 0.0;
    let mut last_supported = None;
    for (index, log_weight) in log_weights.iter().enumerate() {
        if let Some(log_weight) = log_weight {
            let probability = (*log_weight - log_mass).exp();
            if probability == 0.0 {
                continue;
            }
            cumulative += probability;
            last_supported = Some(index);
            if draw < cumulative {
                return Some(index);
            }
        }
    }
    last_supported
}

#[derive(Clone, Debug)]
struct SeededRng {
    state: u64,
}

impl SeededRng {
    fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 { RNG_ZERO_SEED } else { seed },
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut value = self.state;
        value ^= value >> 12;
        value ^= value << 25;
        value ^= value >> 27;
        self.state = value;
        value.wrapping_mul(RNG_MULTIPLIER)
    }

    fn unit_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * UNIT_53_SCALE
    }
}

/// Configuration for a conservative draft-length controller.
#[derive(Clone, Debug, PartialEq)]
pub struct ControllerConfig {
    pub min_draft_len: usize,
    pub max_draft_len: usize,
    pub initial_draft_len: usize,
    pub target_latency_ms: f64,
    pub safety_margin: f64,
}

/// Invalid controller configuration or observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControllerError {
    InvalidConfiguration,
    InvalidObservation,
}

impl fmt::Display for ControllerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfiguration => {
                write!(formatter, "invalid adaptive controller configuration")
            }
            Self::InvalidObservation => {
                write!(formatter, "invalid adaptive controller observation")
            }
        }
    }
}

impl std::error::Error for ControllerError {}

/// Bounded EWMA controller driven by observed acceptance and verifier latency.
#[derive(Clone, Debug)]
pub struct DraftLengthController {
    config: ControllerConfig,
    draft_len: usize,
    acceptance_ewma: Option<f64>,
    latency_ewma: Option<f64>,
}

impl DraftLengthController {
    pub fn new(config: ControllerConfig) -> Result<Self, ControllerError> {
        if config.min_draft_len == 0
            || config.max_draft_len > MAX_DRAFT_LEN
            || config.min_draft_len > config.initial_draft_len
            || config.initial_draft_len > config.max_draft_len
            || !config.target_latency_ms.is_finite()
            || config.target_latency_ms <= 0.0
            || !config.safety_margin.is_finite()
            || !(0.0..1.0).contains(&config.safety_margin)
        {
            return Err(ControllerError::InvalidConfiguration);
        }
        Ok(Self {
            draft_len: config.initial_draft_len,
            config,
            acceptance_ewma: None,
            latency_ewma: None,
        })
    }

    pub fn draft_len(&self) -> usize {
        self.draft_len
    }

    pub fn acceptance_estimate(&self) -> Option<f64> {
        self.acceptance_ewma
    }

    pub fn latency_estimate_ms(&self) -> Option<f64> {
        self.latency_ewma
    }

    pub fn observe(
        &mut self,
        accepted: usize,
        proposed: usize,
        measured_latency_ms: f64,
    ) -> Result<usize, ControllerError> {
        if proposed == 0
            || proposed > MAX_DRAFT_LEN
            || accepted > proposed
            || !measured_latency_ms.is_finite()
            || measured_latency_ms < 0.0
        {
            return Err(ControllerError::InvalidObservation);
        }
        let observed_acceptance = accepted as f64 / proposed as f64;
        self.acceptance_ewma = Some(ewma(self.acceptance_ewma, observed_acceptance));
        self.latency_ewma = Some(ewma(self.latency_ewma, measured_latency_ms));

        let latency = self.latency_ewma.expect("updated above");
        let acceptance = self.acceptance_ewma.expect("updated above");
        let upper_latency = self.config.target_latency_ms * (1.0 + self.config.safety_margin);
        let lower_latency = self.config.target_latency_ms * (1.0 - self.config.safety_margin);
        if latency > upper_latency || acceptance < 0.25 {
            let scaled = (self.draft_len as f64 * 0.8).floor() as usize;
            self.draft_len = scaled.max(self.config.min_draft_len);
        } else if latency < lower_latency && acceptance >= 0.75 {
            let scaled = (self.draft_len as f64 * 1.2).ceil() as usize;
            self.draft_len = self
                .draft_len
                .saturating_add(1)
                .max(scaled)
                .min(self.config.max_draft_len);
        }
        Ok(self.draft_len)
    }
}

fn ewma(previous: Option<f64>, observed: f64) -> f64 {
    match previous {
        Some(previous) => 0.2 * observed + 0.8 * previous,
        None => observed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dist(values: &[f64]) -> Vec<Option<f64>> {
        values.iter().copied().map(Some).collect()
    }

    fn simple_block(seed: u64) -> Block {
        Block {
            vocab_size: 3,
            eos_token: 2,
            seed,
            draft: vec![DraftProposal {
                token: 0,
                log_probs: dist(&[0.5_f64.ln(), 0.3_f64.ln(), 0.2_f64.ln()]),
            }],
            verifier: vec![dist(&[0.2_f64.ln(), 0.5_f64.ln(), 0.3_f64.ln()])],
        }
    }

    #[test]
    fn seeded_rejection_replays_and_preserves_residual_mass() {
        let first = speculate(&simple_block(2)).unwrap();
        let replay = speculate(&simple_block(2)).unwrap();
        assert_eq!(first, replay);
        assert_eq!(first.accepted_length, 0);
        assert_eq!(first.rejection_position, Some(0));
        assert!(first.fallback_used);
        assert!((first.residual_mass - 0.3).abs() < 1e-12);
        assert_eq!(first.tokens, vec![1]);
        assert!((first.acceptance_probability_mean - 0.4).abs() < 1e-12);
    }

    #[test]
    fn accepted_tokens_remain_a_prefix_when_later_proposal_is_rejected() {
        let block = Block {
            vocab_size: 2,
            eos_token: 1,
            seed: 2,
            draft: vec![
                DraftProposal {
                    token: 0,
                    log_probs: vec![0.5_f64.ln().into(), 0.5_f64.ln().into()],
                },
                DraftProposal {
                    token: 0,
                    log_probs: vec![0.8_f64.ln().into(), 0.2_f64.ln().into()],
                },
            ],
            verifier: vec![
                vec![0.5_f64.ln().into(), 0.5_f64.ln().into()],
                vec![0.2_f64.ln().into(), 0.8_f64.ln().into()],
            ],
        };
        let result = speculate(&block).unwrap();
        assert_eq!(result.tokens, vec![0, 1]);
        assert_eq!(result.accepted_length, 1);
        assert_eq!(result.rejection_position, Some(1));
        assert!(result.fallback_used);
    }

    #[test]
    fn randomized_residual_mass_conserves_probability() {
        let mut rng = SeededRng::new(0x5eed);
        for _ in 0..100 {
            let draft_weights: Vec<f64> = (0..7).map(|_| rng.unit_f64() + 1e-12).collect();
            let verifier_weights: Vec<f64> = (0..7).map(|_| rng.unit_f64() + 1e-12).collect();
            let draft_total: f64 = draft_weights.iter().sum();
            let verifier_total: f64 = verifier_weights.iter().sum();
            let draft: Vec<Option<f64>> = draft_weights
                .iter()
                .map(|weight| Some((weight / draft_total).ln()))
                .collect();
            let verifier: Vec<Option<f64>> = verifier_weights
                .iter()
                .map(|weight| Some((weight / verifier_total).ln()))
                .collect();
            let residual = residual_log_probs(&verifier, &draft);
            let residual_mass: f64 = residual.iter().flatten().map(|weight| weight.exp()).sum();
            let overlap: f64 = verifier
                .iter()
                .zip(&draft)
                .map(|(p, q)| {
                    p.expect("generated distribution")
                        .exp()
                        .min(q.expect("generated distribution").exp())
                })
                .sum();
            assert!((residual_mass + overlap - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn accepted_eos_ends_prefix_without_bonus_draw() {
        let block = Block {
            vocab_size: 2,
            eos_token: 1,
            seed: 7,
            draft: vec![DraftProposal {
                token: 1,
                log_probs: vec![None, Some(0.0)],
            }],
            verifier: vec![vec![None, Some(0.0)], vec![None, Some(0.0)]],
        };
        let result = speculate(&block).unwrap();
        assert_eq!(result.tokens, vec![1]);
        assert_eq!(result.accepted_length, 1);
        assert!(result.stopped_on_eos);
        assert_eq!(result.bonus_token, None);
    }

    #[test]
    fn bonus_is_sampled_after_full_acceptance() {
        let mut block = Block {
            vocab_size: 2,
            eos_token: 1,
            seed: 11,
            draft: vec![DraftProposal {
                token: 0,
                log_probs: vec![Some(0.0), None],
            }],
            verifier: vec![vec![Some(0.0), None], vec![None, Some(0.0)]],
        };
        let result = speculate(&block).unwrap();
        assert_eq!(result.tokens, vec![0, 1]);
        assert_eq!(result.accepted_length, 1);
        assert_eq!(result.bonus_token, Some(1));
        assert!(result.stopped_on_eos);
        block.verifier.pop();
        let without_bonus = speculate(&block).unwrap();
        assert_eq!(without_bonus.tokens, vec![0]);
    }

    #[test]
    fn malformed_vectors_and_lengths_are_rejected() {
        let mut block = simple_block(1);
        block.verifier[0].pop();
        assert!(matches!(
            speculate(&block),
            Err(SpeculativeError::VectorLength { .. })
        ));

        let mut block = simple_block(1);
        block.verifier.clear();
        assert_eq!(
            speculate(&block),
            Err(SpeculativeError::InvalidVerifierLength)
        );

        let mut block = simple_block(1);
        block.draft[0].log_probs = vec![None, Some(0.6_f64.ln()), Some(0.4_f64.ln())];
        assert_eq!(
            speculate(&block),
            Err(SpeculativeError::ZeroProbabilityProposal { position: 0 })
        );
    }

    #[test]
    fn json_parser_bounds_sequence_sizes_and_record_bytes() {
        let mut oversized_draft =
            String::from(r#"{"vocab_size":1,"eos_token":0,"seed":1,"draft":["#);
        for index in 0..=MAX_DRAFT_LEN {
            if index > 0 {
                oversized_draft.push(',');
            }
            oversized_draft.push_str(r#"{"token":0,"log_probs":[0.0]}"#);
        }
        oversized_draft.push_str(r#"],"verifier":[[0.0]]}"#);
        assert!(parse_json_line(oversized_draft.as_bytes()).is_err());

        let oversized_record = vec![b' '; MAX_JSONL_RECORD_BYTES + 1];
        assert!(matches!(
            parse_json_line(&oversized_record),
            Err(BlockParseError::RecordTooLarge)
        ));
    }

    #[test]
    fn probability_vectors_are_normalized_and_zero_probability_is_null() {
        let mut block = simple_block(1);
        block.draft[0].log_probs = vec![Some(0.0), None, None];
        block.verifier[0] = vec![Some(0.0), None, None];
        let result = speculate(&block).unwrap();
        assert_eq!(result.tokens, vec![0]);
        assert_eq!(result.acceptance_probability_mean, 1.0);

        block.verifier[0][0] = Some(-1.0);
        assert!(matches!(
            speculate(&block),
            Err(SpeculativeError::UnnormalizedDistribution { .. })
        ));
    }

    #[test]
    fn controller_tracks_latency_and_honors_bounds() {
        let config = ControllerConfig {
            min_draft_len: 2,
            max_draft_len: 8,
            initial_draft_len: 4,
            target_latency_ms: 10.0,
            safety_margin: 0.1,
        };
        let mut controller = DraftLengthController::new(config).unwrap();
        assert_eq!(controller.observe(8, 8, 5.0).unwrap(), 5);
        assert_eq!(controller.observe(1, 8, 20.0).unwrap(), 6);
        assert!((controller.acceptance_estimate().unwrap() - 0.825).abs() < 1e-12);
        assert!(controller.latency_estimate_ms().unwrap() > 5.0);
        for _ in 0..10 {
            controller.observe(0, 8, 30.0).unwrap();
        }
        assert_eq!(controller.draft_len(), 2);
    }
}
