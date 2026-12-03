use std::fmt;

const LN_2_SQUARED: f64 = std::f64::consts::LN_2 * std::f64::consts::LN_2;
const MEBIBYTE: f64 = 1_048_576.0;
pub const MAX_HASHES: u32 = 64;
pub const MAX_SIMULATION_ITEMS: u64 = 1_000_000;
pub const MAX_NEGATIVE_QUERIES: u64 = 1_000_000;
pub const MAX_CANDIDATES: usize = 128;
pub const MAX_FILTER_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_HASH_PROBES: u128 = 100_000_000;
pub const FALSE_POSITIVE_CONFIDENCE: f64 = 0.99;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannerError(String);

impl PlannerError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for PlannerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for PlannerError {}

pub type Result<T> = std::result::Result<T, PlannerError>;

/// Deterministic hash derivation. These non-cryptographic hashes are intended
/// for repeatable planning and simulation, not adversarially controlled keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashMode {
    DoubleHash,
    EnhancedDoubleHash,
}

impl HashMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::DoubleHash => "double_hash",
            Self::EnhancedDoubleHash => "enhanced_double_hash",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SizingRecommendation {
    pub expected_items: u64,
    pub target_false_positive_rate: f64,
    pub theoretical_bits: u64,
    pub bytes: u64,
    pub bits_per_item: f64,
    pub theoretical_hashes: u32,
    pub predicted_false_positive_rate: f64,
}

/// Return the standard minimum bit count and rounded optimal hash count.
/// An empty filter is represented by one bit and one hash.
pub fn optimal_sizing(
    expected_items: u64,
    target_false_positive_rate: f64,
) -> Result<SizingRecommendation> {
    validate_target(target_false_positive_rate)?;
    let theoretical_bits = if expected_items == 0 {
        1
    } else {
        let raw = -(expected_items as f64) * target_false_positive_rate.ln() / LN_2_SQUARED;
        if !raw.is_finite() || raw >= u64::MAX as f64 {
            return Err(PlannerError::new(
                "the requested sizing exceeds the supported bit-count range",
            ));
        }
        (raw.ceil() as u64).max(1)
    };
    let theoretical_hashes = optimal_hash_count(expected_items, theoretical_bits);
    let bytes = bytes_for_bits(theoretical_bits)?;
    let bits_per_item = if expected_items == 0 {
        0.0
    } else {
        theoretical_bits as f64 / expected_items as f64
    };
    let predicted_false_positive_rate =
        false_positive_probability(expected_items, theoretical_bits, theoretical_hashes)?;
    Ok(SizingRecommendation {
        expected_items,
        target_false_positive_rate,
        theoretical_bits,
        bytes,
        bits_per_item,
        theoretical_hashes,
        predicted_false_positive_rate,
    })
}

/// Estimate the Bloom-filter false-positive probability using `ln_1p` and
/// `exp_m1` to retain precision when the bit occupancy is small.
pub fn false_positive_probability(inserted_items: u64, bits: u64, hashes: u32) -> Result<f64> {
    if bits == 0 {
        return Err(PlannerError::new("bit count must be greater than zero"));
    }
    validate_hashes(hashes)?;
    if inserted_items == 0 {
        return Ok(0.0);
    }
    let log_unset_probability = (-1.0 / bits as f64).ln_1p();
    let set_probability =
        -((hashes as f64) * (inserted_items as f64) * log_unset_probability).exp_m1();
    let probability = set_probability.powf(hashes as f64);
    if probability.is_finite() && (0.0..=1.0).contains(&probability) {
        Ok(probability)
    } else {
        Err(PlannerError::new(
            "false-positive calculation was outside [0, 1]",
        ))
    }
}

#[derive(Clone, Debug)]
pub struct BloomFilter {
    bits: u64,
    hashes: u32,
    seed: u64,
    hash_mode: HashMode,
    storage: Vec<u8>,
}

impl BloomFilter {
    pub fn new(bits: u64, hashes: u32, seed: u64, hash_mode: HashMode) -> Result<Self> {
        if bits == 0 {
            return Err(PlannerError::new("bit count must be greater than zero"));
        }
        validate_hashes(hashes)?;
        let bytes = bytes_for_bits(bits)?;
        if bytes > MAX_FILTER_BYTES {
            return Err(PlannerError::new(format!(
                "filter allocation exceeds the {MAX_FILTER_BYTES}-byte simulation limit"
            )));
        }
        let storage_len = usize::try_from(bytes)
            .map_err(|_| PlannerError::new("filter allocation does not fit this platform"))?;
        Ok(Self {
            bits,
            hashes,
            seed,
            hash_mode,
            storage: vec![0; storage_len],
        })
    }

    pub fn bit_count(&self) -> u64 {
        self.bits
    }

    pub fn hash_count(&self) -> u32 {
        self.hashes
    }

    pub fn insert(&mut self, key: &[u8]) -> bool {
        let (first, second) = hash_pair(key, self.seed);
        let mut changed = false;
        for index in 0..self.hashes {
            let bit = position(first, second, index, self.bits, self.hash_mode);
            let byte = (bit / 8) as usize;
            let mask = 1u8 << (bit % 8) as u32;
            changed |= self.storage[byte] & mask == 0;
            self.storage[byte] |= mask;
        }
        changed
    }

    pub fn contains(&self, key: &[u8]) -> bool {
        let (first, second) = hash_pair(key, self.seed);
        (0..self.hashes).all(|index| {
            let bit = position(first, second, index, self.bits, self.hash_mode);
            let byte = (bit / 8) as usize;
            let mask = 1u8 << (bit % 8) as u32;
            self.storage[byte] & mask != 0
        })
    }
}

#[derive(Clone, Debug)]
pub struct PlannerConfig {
    pub expected_items: u64,
    pub target_false_positive_rate: f64,
    pub max_memory_bytes: u64,
    pub negative_queries: u64,
    pub seed: u64,
    pub hash_mode: HashMode,
    /// Optional explicit sweep values. When absent, the planner creates
    /// budgets around the theoretical size and hash counts near each optimum.
    pub candidate_bit_budgets: Option<Vec<u64>>,
    pub candidate_hash_counts: Option<Vec<u32>>,
}

impl Default for PlannerConfig {
    fn default() -> Self {
        Self {
            expected_items: 10_000,
            target_false_positive_rate: 0.01,
            max_memory_bytes: 1_048_576,
            negative_queries: 20_000,
            seed: 7,
            hash_mode: HashMode::DoubleHash,
            candidate_bit_budgets: None,
            candidate_hash_counts: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatisticalBound {
    pub method: &'static str,
    pub confidence_level: f64,
    pub query_count: u64,
    pub absolute_error_bound: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MemoryEfficiency {
    pub bits_per_item: f64,
    /// Projected false positives per MiB at the observed false-positive rate.
    pub observed_false_positives_per_mib: f64,
    /// Projected false positives per MiB at the analytic predicted rate.
    pub predicted_false_positives_per_mib: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CandidateResult {
    pub bits: u64,
    pub bytes: u64,
    pub hashes: u32,
    pub predicted_false_positive_rate: f64,
    pub observed_false_positive_rate: f64,
    pub false_positives: u64,
    pub predicted_false_positives: f64,
    pub within_statistical_bound: bool,
    pub selected: bool,
    pub memory_efficiency: MemoryEfficiency,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SweepReport {
    pub schema_version: u32,
    pub expected_items: u64,
    pub inserted_items: u64,
    pub negative_queries: u64,
    pub seed: u64,
    pub hash_mode: HashMode,
    pub max_memory_bytes: u64,
    pub target_false_positive_rate: f64,
    pub theoretical_recommendation: SizingRecommendation,
    pub statistical_bound: StatisticalBound,
    pub selected_candidate_index: usize,
    pub selection_reason: &'static str,
    pub candidates: Vec<CandidateResult>,
}

impl SweepReport {
    /// Serialize this fixed report schema as compact JSON with stable field and
    /// candidate ordering. All string fields are controlled static labels.
    pub fn to_json(&self) -> String {
        let recommendation = &self.theoretical_recommendation;
        let candidates = self.candidates.iter().map(|candidate| {
            let efficiency = &candidate.memory_efficiency;
            format!(
                "{{\"bits\":{},\"bytes\":{},\"hashes\":{},\"predicted_false_positive_rate\":{},\"observed_false_positive_rate\":{},\"false_positives\":{},\"predicted_false_positives\":{},\"within_statistical_bound\":{},\"selected\":{},\"memory_efficiency\":{{\"bits_per_item\":{},\"observed_false_positives_per_mib\":{},\"predicted_false_positives_per_mib\":{}}}}}",
                candidate.bits,
                candidate.bytes,
                candidate.hashes,
                json_number(candidate.predicted_false_positive_rate),
                json_number(candidate.observed_false_positive_rate),
                candidate.false_positives,
                json_number(candidate.predicted_false_positives),
                candidate.within_statistical_bound,
                candidate.selected,
                json_number(efficiency.bits_per_item),
                json_number(efficiency.observed_false_positives_per_mib),
                json_number(efficiency.predicted_false_positives_per_mib),
            )
        }).collect::<Vec<_>>().join(",");
        format!(
            "{{\"schema_version\":{},\"expected_items\":{},\"inserted_items\":{},\"negative_queries\":{},\"seed\":{},\"hash_mode\":\"{}\",\"max_memory_bytes\":{},\"target_false_positive_rate\":{},\"theoretical_recommendation\":{{\"expected_items\":{},\"target_false_positive_rate\":{},\"theoretical_bits\":{},\"bytes\":{},\"bits_per_item\":{},\"theoretical_hashes\":{},\"predicted_false_positive_rate\":{}}},\"statistical_bound\":{{\"method\":\"{}\",\"confidence_level\":{},\"query_count\":{},\"absolute_error_bound\":{}}},\"selected_candidate_index\":{},\"selection_reason\":\"{}\",\"candidates\":[{}]}}",
            self.schema_version,
            self.expected_items,
            self.inserted_items,
            self.negative_queries,
            self.seed,
            self.hash_mode.as_str(),
            self.max_memory_bytes,
            json_number(self.target_false_positive_rate),
            recommendation.expected_items,
            json_number(recommendation.target_false_positive_rate),
            recommendation.theoretical_bits,
            recommendation.bytes,
            json_number(recommendation.bits_per_item),
            recommendation.theoretical_hashes,
            json_number(recommendation.predicted_false_positive_rate),
            self.statistical_bound.method,
            json_number(self.statistical_bound.confidence_level),
            self.statistical_bound.query_count,
            json_number(self.statistical_bound.absolute_error_bound),
            self.selected_candidate_index,
            self.selection_reason,
            candidates,
        )
    }
}

fn json_number(value: f64) -> String {
    debug_assert!(value.is_finite());
    if value == 0.0 {
        "0".into()
    } else {
        value.to_string()
    }
}

pub fn run_sweep(config: &PlannerConfig) -> Result<SweepReport> {
    validate_config(config)?;
    let theoretical_recommendation =
        optimal_sizing(config.expected_items, config.target_false_positive_rate)?;
    let maximum_bits = config.max_memory_bytes.checked_mul(8).ok_or_else(|| {
        PlannerError::new("maximum memory budget overflows bit-count representation")
    })?;
    let bit_budgets = candidate_budgets(
        config,
        theoretical_recommendation.theoretical_bits,
        maximum_bits,
    )?;
    let mut combinations = Vec::new();
    for bits in bit_budgets {
        let hash_counts = candidate_hashes(config, bits);
        for hashes in hash_counts {
            combinations.push((bits, hashes));
        }
    }
    combinations.sort_unstable();
    combinations.dedup();
    if combinations.is_empty() || combinations.len() > MAX_CANDIDATES {
        return Err(PlannerError::new(format!(
            "candidate count must be between 1 and {MAX_CANDIDATES}"
        )));
    }
    let total_probes = (config.expected_items as u128 + config.negative_queries as u128)
        .checked_mul(combinations.iter().map(|(_, hashes)| *hashes as u128).sum())
        .ok_or_else(|| PlannerError::new("simulation work estimate overflowed"))?;
    if total_probes > MAX_HASH_PROBES {
        return Err(PlannerError::new(format!("simulation requires {total_probes} hash probes, exceeding the {MAX_HASH_PROBES} probe limit")));
    }

    let bound =
        (2.0 / (1.0 - FALSE_POSITIVE_CONFIDENCE)).ln() / (2.0 * config.negative_queries as f64);
    let statistical_bound = StatisticalBound {
        method: "Hoeffding two-sided absolute error bound",
        confidence_level: FALSE_POSITIVE_CONFIDENCE,
        query_count: config.negative_queries,
        absolute_error_bound: bound.sqrt(),
    };
    let mut candidates = Vec::with_capacity(combinations.len());
    for (bits, hashes) in combinations {
        let predicted = false_positive_probability(config.expected_items, bits, hashes)?;
        let bytes = bytes_for_bits(bits)?;
        let mut filter = BloomFilter::new(bits, hashes, config.seed, config.hash_mode)?;
        for index in 0..config.expected_items {
            let key = workload_key(config.seed, b'I', index);
            filter.insert(&key);
        }
        let mut false_positives = 0u64;
        for index in 0..config.negative_queries {
            let key = workload_key(config.seed, b'Q', index);
            false_positives += u64::from(filter.contains(&key));
        }
        let observed = false_positives as f64 / config.negative_queries as f64;
        let bytes_scale = MEBIBYTE / bytes as f64;
        candidates.push(CandidateResult {
            bits,
            bytes,
            hashes,
            predicted_false_positive_rate: predicted,
            observed_false_positive_rate: observed,
            false_positives,
            predicted_false_positives: predicted * config.negative_queries as f64,
            within_statistical_bound: (observed - predicted).abs()
                <= statistical_bound.absolute_error_bound,
            selected: false,
            memory_efficiency: MemoryEfficiency {
                bits_per_item: if config.expected_items == 0 {
                    0.0
                } else {
                    bits as f64 / config.expected_items as f64
                },
                observed_false_positives_per_mib: observed
                    * config.negative_queries as f64
                    * bytes_scale,
                predicted_false_positives_per_mib: predicted
                    * config.negative_queries as f64
                    * bytes_scale,
            },
        });
    }

    let selected_candidate_index = choose_candidate(&candidates, config.target_false_positive_rate);
    let selection_reason = if candidates.iter().any(|candidate| {
        candidate.predicted_false_positive_rate <= config.target_false_positive_rate
    }) {
        "smallest memory budget that meets the target predicted false-positive rate"
    } else {
        "lowest predicted false-positive rate available under the memory budget"
    };
    candidates[selected_candidate_index].selected = true;
    Ok(SweepReport {
        schema_version: 1,
        expected_items: config.expected_items,
        inserted_items: config.expected_items,
        negative_queries: config.negative_queries,
        seed: config.seed,
        hash_mode: config.hash_mode,
        max_memory_bytes: config.max_memory_bytes,
        target_false_positive_rate: config.target_false_positive_rate,
        theoretical_recommendation,
        statistical_bound,
        selected_candidate_index,
        selection_reason,
        candidates,
    })
}

fn validate_config(config: &PlannerConfig) -> Result<()> {
    validate_target(config.target_false_positive_rate)?;
    if config.expected_items > MAX_SIMULATION_ITEMS {
        return Err(PlannerError::new(format!(
            "expected items exceed the {MAX_SIMULATION_ITEMS}-item simulation limit"
        )));
    }
    if config.negative_queries == 0 || config.negative_queries > MAX_NEGATIVE_QUERIES {
        return Err(PlannerError::new(format!(
            "negative query count must be between 1 and {MAX_NEGATIVE_QUERIES}"
        )));
    }
    if config.max_memory_bytes == 0 || config.max_memory_bytes > MAX_FILTER_BYTES {
        return Err(PlannerError::new(format!(
            "maximum memory must be between 1 and {MAX_FILTER_BYTES} bytes"
        )));
    }
    if let Some(bits) = &config.candidate_bit_budgets {
        if bits.is_empty() || bits.len() > MAX_CANDIDATES {
            return Err(PlannerError::new(format!(
                "explicit bit budgets must contain between 1 and {MAX_CANDIDATES} values"
            )));
        }
    }
    if let Some(hashes) = &config.candidate_hash_counts {
        if hashes.is_empty() || hashes.len() > MAX_CANDIDATES {
            return Err(PlannerError::new(format!(
                "explicit hash counts must contain between 1 and {MAX_CANDIDATES} values"
            )));
        }
        for &count in hashes {
            validate_hashes(count)?;
        }
    }
    Ok(())
}

fn validate_target(target: f64) -> Result<()> {
    if !target.is_finite() || !(0.0..1.0).contains(&target) || target == 0.0 {
        return Err(PlannerError::new(
            "target false-positive rate must be finite and strictly between 0 and 1",
        ));
    }
    Ok(())
}

fn validate_hashes(hashes: u32) -> Result<()> {
    if hashes == 0 || hashes > MAX_HASHES {
        return Err(PlannerError::new(format!(
            "hash count must be between 1 and {MAX_HASHES}"
        )));
    }
    Ok(())
}

fn bytes_for_bits(bits: u64) -> Result<u64> {
    bits.checked_add(7)
        .map(|rounded| rounded / 8)
        .ok_or_else(|| PlannerError::new("bit count overflows byte-count representation"))
}

fn optimal_hash_count(items: u64, bits: u64) -> u32 {
    if items == 0 {
        return 1;
    }
    ((bits as f64 / items as f64) * std::f64::consts::LN_2)
        .round()
        .clamp(1.0, MAX_HASHES as f64) as u32
}

fn candidate_budgets(config: &PlannerConfig, optimum: u64, maximum: u64) -> Result<Vec<u64>> {
    let mut budgets = if let Some(explicit) = &config.candidate_bit_budgets {
        explicit.clone()
    } else if maximum < optimum {
        vec![maximum]
    } else {
        let mut values = vec![
            ((optimum as f64 * 0.5).floor() as u64).max(1),
            optimum,
            (optimum as f64 * 1.25).ceil() as u64,
            (optimum as f64 * 1.5).ceil() as u64,
            (optimum as f64 * 2.0).ceil() as u64,
            maximum,
        ];
        values.sort_unstable();
        values.dedup();
        values
    };
    budgets.sort_unstable();
    budgets.dedup();
    for &bits in &budgets {
        if bits == 0 || bits > maximum {
            return Err(PlannerError::new(format!(
                "candidate bit budget {bits} must be between 1 and the maximum {maximum}"
            )));
        }
        if bytes_for_bits(bits)? > MAX_FILTER_BYTES {
            return Err(PlannerError::new(
                "candidate filter exceeds the simulation allocation limit",
            ));
        }
    }
    Ok(budgets)
}

fn candidate_hashes(config: &PlannerConfig, bits: u64) -> Vec<u32> {
    let mut hashes = if let Some(explicit) = &config.candidate_hash_counts {
        explicit.clone()
    } else {
        let center = optimal_hash_count(config.expected_items, bits);
        vec![
            center.saturating_sub(1).max(1),
            center,
            center.saturating_add(1).min(MAX_HASHES),
        ]
    };
    hashes.sort_unstable();
    hashes.dedup();
    hashes
}

fn choose_candidate(candidates: &[CandidateResult], target: f64) -> usize {
    candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| candidate.predicted_false_positive_rate <= target)
        .min_by(|(_, left), (_, right)| {
            left.bytes
                .cmp(&right.bytes)
                .then_with(|| {
                    left.predicted_false_positive_rate
                        .total_cmp(&right.predicted_false_positive_rate)
                })
                .then_with(|| left.hashes.cmp(&right.hashes))
        })
        .or_else(|| {
            candidates
                .iter()
                .enumerate()
                .min_by(|(_, left), (_, right)| {
                    left.predicted_false_positive_rate
                        .total_cmp(&right.predicted_false_positive_rate)
                        .then_with(|| left.bytes.cmp(&right.bytes))
                        .then_with(|| left.hashes.cmp(&right.hashes))
                })
        })
        .map(|(index, _)| index)
        .unwrap_or(0)
}

fn workload_key(seed: u64, domain: u8, index: u64) -> [u8; 9] {
    let id = splitmix64(seed ^ index.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let mut key = [0u8; 9];
    key[0] = domain;
    key[1..].copy_from_slice(&id.to_le_bytes());
    key
}

fn hash_pair(key: &[u8], seed: u64) -> (u64, u64) {
    (stable_hash(key, seed, 0), stable_hash(key, seed, 1) | 1)
}

fn stable_hash(key: &[u8], seed: u64, domain: u64) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64 ^ seed ^ domain.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for &byte in key {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    splitmix64(hash ^ key.len() as u64)
}

fn splitmix64(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

fn position(first: u64, second: u64, index: u32, bits: u64, mode: HashMode) -> u64 {
    let i = u128::from(index);
    let mut value = u128::from(first) + i * u128::from(second);
    if mode == HashMode::EnhancedDoubleHash {
        value += i * i.saturating_sub(1) / 2;
    }
    (value % u128::from(bits)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizing_is_monotonic_and_matches_the_standard_formula() {
        let base = optimal_sizing(1_000, 0.01).unwrap();
        assert_eq!(base.theoretical_bits, 9_586);
        assert_eq!(base.theoretical_hashes, 7);
        assert!(optimal_sizing(2_000, 0.01).unwrap().theoretical_bits >= base.theoretical_bits);
        assert!(optimal_sizing(1_000, 0.001).unwrap().theoretical_bits > base.theoretical_bits);
        assert_eq!(
            optimal_sizing(0, 0.01)
                .unwrap()
                .predicted_false_positive_rate,
            0.0
        );
        assert!(optimal_sizing(1, f64::NAN).is_err());
        assert!(optimal_sizing(1, 1.0).is_err());
        assert!(optimal_sizing(u64::MAX, f64::MIN_POSITIVE).is_err());
    }

    #[test]
    fn probability_is_stable_at_edges_and_rejects_invalid_dimensions() {
        assert_eq!(false_positive_probability(0, 1, 1).unwrap(), 0.0);
        assert_eq!(false_positive_probability(1, 1, 4).unwrap(), 1.0);
        assert!(false_positive_probability(1, 0, 1).is_err());
        assert!(false_positive_probability(1, 8, 0).is_err());
        let small = false_positive_probability(10_000, 10_000_000_000, 7).unwrap();
        assert!(small.is_finite() && (0.0..1e-10).contains(&small));
        let large = false_positive_probability(u64::MAX, u64::MAX, MAX_HASHES).unwrap();
        assert!(large.is_finite() && (0.0..=1.0).contains(&large));
    }

    #[test]
    fn seeded_filters_are_repeatable_in_both_hash_modes() {
        let keys: Vec<Vec<u8>> = (0..500).map(|i| format!("key-{i}").into_bytes()).collect();
        for mode in [HashMode::DoubleHash, HashMode::EnhancedDoubleHash] {
            let mut first = BloomFilter::new(16_384, 5, 91, mode).unwrap();
            let mut second = BloomFilter::new(16_384, 5, 91, mode).unwrap();
            for key in &keys {
                first.insert(key);
                second.insert(key);
            }
            assert!(keys.iter().all(|key| first.contains(key)));
            assert!(keys
                .iter()
                .all(|key| first.contains(key) == second.contains(key)));
            assert!(BloomFilter::new(16_384, 0, 91, mode).is_err());
        }
    }

    #[test]
    fn sweep_respects_memory_bounds_reports_efficiency_and_repeats_exactly() {
        let config = PlannerConfig {
            expected_items: 4_000,
            target_false_positive_rate: 0.02,
            max_memory_bytes: 64_000,
            negative_queries: 100_000,
            seed: 2027,
            hash_mode: HashMode::EnhancedDoubleHash,
            candidate_bit_budgets: Some(vec![30_000, 60_000, 120_000]),
            candidate_hash_counts: Some(vec![3, 5, 7]),
        };
        let first = run_sweep(&config).unwrap();
        let second = run_sweep(&config).unwrap();
        assert_eq!(first.to_json(), second.to_json());
        assert!(first
            .candidates
            .iter()
            .all(|candidate| candidate.bytes <= config.max_memory_bytes));
        assert_eq!(
            first
                .candidates
                .iter()
                .filter(|candidate| candidate.selected)
                .count(),
            1
        );
        assert!(first
            .candidates
            .iter()
            .all(|candidate| candidate.within_statistical_bound));
        assert!(first
            .candidates
            .iter()
            .all(|candidate| candidate.memory_efficiency.bits_per_item > 0.0));
        let rates: Vec<_> = [3, 5, 7]
            .iter()
            .map(|hashes| {
                false_positive_probability(config.expected_items, 60_000, *hashes).unwrap()
            })
            .collect();
        assert!(rates.windows(2).all(|window| window[0] >= window[1]));
        let rates_by_budget: Vec<_> = [30_000, 60_000, 120_000]
            .iter()
            .map(|bits| false_positive_probability(config.expected_items, *bits, 5).unwrap())
            .collect();
        assert!(rates_by_budget
            .windows(2)
            .all(|window| window[0] >= window[1]));
    }

    #[test]
    fn planner_rejects_unbounded_simulation_and_over_budget_candidates() {
        let config = PlannerConfig {
            candidate_bit_budgets: Some(vec![u64::MAX]),
            ..PlannerConfig::default()
        };
        assert!(run_sweep(&config).is_err());
        let oversized = PlannerConfig {
            expected_items: MAX_SIMULATION_ITEMS + 1,
            ..PlannerConfig::default()
        };
        assert!(run_sweep(&oversized).is_err());
    }
}
