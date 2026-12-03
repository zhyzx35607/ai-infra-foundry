use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_ROWS: u64 = 1_000_000_000;
pub const MAX_CARDINALITY: u64 = 100_000_000;
pub const MAX_VALUE_WIDTH: u64 = 1_048_576;
pub const MAX_HISTOGRAM_ENTRIES: usize = 1_000_000;
pub const MAX_WORKLOAD_COLUMNS: usize = 10_000;

const MAX_METADATA_BYTES: u64 = 1_048_576;
const MAX_ALIGNMENT_BYTES: u64 = 1_048_576;
const MAX_RUN_LENGTH_BYTES: u64 = 16;
const MAX_WORK_WEIGHT: f64 = 1_000_000_000.0;

/// Bounded summary for one column. `value_width_bytes` is the uniform value
/// width unless `distinct_value_widths_bytes` is supplied alongside a
/// frequency histogram.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnStats {
    pub name: String,
    pub row_count: u64,
    pub cardinality: u64,
    pub value_width_bytes: u64,
    #[serde(default)]
    pub null_fraction: f64,
    #[serde(default, alias = "frequency_histogram")]
    pub frequencies: Option<Vec<u64>>,
    #[serde(default)]
    pub distinct_value_widths_bytes: Option<Vec<u64>>,
    /// Exact observed number of runs, if known from the physical order.
    #[serde(default)]
    pub run_count: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostConfig {
    /// Fixed bytes charged per encoded stream/page. Dictionary has two streams.
    #[serde(default = "default_metadata")]
    pub metadata_bytes: u64,
    /// Final encoded representation is rounded up to this byte multiple.
    #[serde(default = "default_alignment")]
    pub alignment_bytes: u64,
    /// Bytes used to store each RLE run's row count.
    #[serde(default = "default_run_length_bytes")]
    pub run_length_bytes: u64,
    #[serde(default = "default_decode")]
    pub decode_work_per_value: f64,
    #[serde(default = "default_lookup")]
    pub dictionary_lookup_work: f64,
    #[serde(default = "default_index_decode")]
    pub dictionary_index_decode_work: f64,
    #[serde(default = "default_run_decode")]
    pub run_length_decode_work_per_run: f64,
}

const fn default_metadata() -> u64 {
    16
}
const fn default_alignment() -> u64 {
    8
}
const fn default_run_length_bytes() -> u64 {
    8
}
const fn default_decode() -> f64 {
    1.0
}
const fn default_lookup() -> f64 {
    0.25
}
const fn default_index_decode() -> f64 {
    0.1
}
const fn default_run_decode() -> f64 {
    0.5
}

impl Default for CostConfig {
    fn default() -> Self {
        Self {
            metadata_bytes: default_metadata(),
            alignment_bytes: default_alignment(),
            run_length_bytes: default_run_length_bytes(),
            decode_work_per_value: default_decode(),
            dictionary_lookup_work: default_lookup(),
            dictionary_index_decode_work: default_index_decode(),
            run_length_decode_work_per_run: default_run_decode(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct EncodingEstimate {
    pub bytes: u64,
    /// Dimensionless operation proxy, not a latency prediction.
    pub decode_work: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ByteDelta {
    pub savings_bytes: u64,
    pub extra_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Analysis {
    pub name: String,
    pub rows: u64,
    pub non_null_rows: u64,
    pub null_bitmap_bytes: u64,
    pub bit_width: u32,
    pub estimated_runs: f64,
    pub run_count_assumption: String,
    pub plain: EncodingEstimate,
    pub dictionary: EncodingEstimate,
    pub run_length: EncodingEstimate,
    pub dictionary_delta_vs_plain: ByteDelta,
    pub run_length_delta_vs_plain: ByteDelta,
    pub recommendation: String,
    pub explanation: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AggregateAnalysis {
    pub column_count: usize,
    pub plain_bytes: u64,
    pub dictionary_bytes: u64,
    pub run_length_bytes: u64,
    pub plain_decode_work: f64,
    pub dictionary_decode_work: f64,
    pub run_length_decode_work: f64,
    pub recommendation: String,
    pub explanation: String,
}

fn add(a: u128, b: u128) -> Result<u128, String> {
    a.checked_add(b)
        .ok_or_else(|| "estimated size overflow".to_string())
}

fn multiply(a: u128, b: u128) -> Result<u128, String> {
    a.checked_mul(b)
        .ok_or_else(|| "estimated size overflow".to_string())
}

fn ceil_div(numerator: u128, denominator: u128) -> Result<u128, String> {
    if denominator == 0 {
        return Err("cannot divide by zero".into());
    }
    let quotient = numerator / denominator;
    quotient
        .checked_add(u128::from(!numerator.is_multiple_of(denominator)))
        .ok_or_else(|| "estimated size overflow".to_string())
}

fn aligned(n: u128, alignment: u64) -> Result<u64, String> {
    let a = u128::from(alignment);
    let rounded = multiply(ceil_div(n, a)?, a)?;
    u64::try_from(rounded).map_err(|_| "estimated size exceeds u64".to_string())
}

fn non_null_rows(row_count: u64, null_fraction: f64) -> u64 {
    ((row_count as f64) * (1.0 - null_fraction)).round() as u64
}

fn validate_config(config: CostConfig) -> Result<(), String> {
    if config.metadata_bytes > MAX_METADATA_BYTES {
        return Err(format!("metadata_bytes must be <= {MAX_METADATA_BYTES}"));
    }
    if config.alignment_bytes == 0 || config.alignment_bytes > MAX_ALIGNMENT_BYTES {
        return Err(format!(
            "alignment_bytes must be in 1..={MAX_ALIGNMENT_BYTES}"
        ));
    }
    if config.run_length_bytes == 0 || config.run_length_bytes > MAX_RUN_LENGTH_BYTES {
        return Err(format!(
            "run_length_bytes must be in 1..={MAX_RUN_LENGTH_BYTES}"
        ));
    }
    for (name, value) in [
        ("decode_work_per_value", config.decode_work_per_value),
        ("dictionary_lookup_work", config.dictionary_lookup_work),
        (
            "dictionary_index_decode_work",
            config.dictionary_index_decode_work,
        ),
        (
            "run_length_decode_work_per_run",
            config.run_length_decode_work_per_run,
        ),
    ] {
        if !value.is_finite() || !(0.0..=MAX_WORK_WEIGHT).contains(&value) {
            return Err(format!(
                "{name} must be finite and in 0..={MAX_WORK_WEIGHT}"
            ));
        }
    }
    Ok(())
}

impl ColumnStats {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || self.name.len() > 256 {
            return Err("name must contain 1..=256 bytes".into());
        }
        if self.row_count > MAX_ROWS {
            return Err(format!("row_count must be <= {MAX_ROWS}"));
        }
        if self.cardinality > MAX_CARDINALITY {
            return Err(format!("cardinality must be <= {MAX_CARDINALITY}"));
        }
        if self.value_width_bytes == 0 || self.value_width_bytes > MAX_VALUE_WIDTH {
            return Err(format!(
                "value_width_bytes must be in 1..={MAX_VALUE_WIDTH}"
            ));
        }
        if !self.null_fraction.is_finite() || !(0.0..=1.0).contains(&self.null_fraction) {
            return Err("null_fraction must be finite and in [0, 1]".into());
        }
        let non_null = non_null_rows(self.row_count, self.null_fraction);
        if (non_null == 0) != (self.cardinality == 0) {
            return Err("cardinality must be zero exactly when there are no non-null rows".into());
        }
        if self.cardinality > non_null {
            return Err("cardinality cannot exceed non-null row count".into());
        }
        if let Some(frequencies) = &self.frequencies {
            if frequencies.len() > MAX_HISTOGRAM_ENTRIES {
                return Err(format!(
                    "frequency histogram must contain at most {MAX_HISTOGRAM_ENTRIES} entries"
                ));
            }
            if frequencies.len() as u64 != self.cardinality {
                return Err("frequency histogram length must equal cardinality".into());
            }
            if frequencies.contains(&0) {
                return Err("frequency histogram entries must be positive".into());
            }
            let sum = frequencies
                .iter()
                .try_fold(0u64, |total, &frequency| total.checked_add(frequency))
                .ok_or("frequency histogram sum overflow")?;
            if sum != non_null {
                return Err(format!(
                    "frequency histogram sums to {sum}; expected {non_null} non-null rows"
                ));
            }
        }
        if let Some(widths) = &self.distinct_value_widths_bytes {
            if widths.len() > MAX_HISTOGRAM_ENTRIES {
                return Err(format!(
                    "distinct_value_widths_bytes must contain at most {MAX_HISTOGRAM_ENTRIES} entries"
                ));
            }
            if widths.len() as u64 != self.cardinality {
                return Err("distinct value widths length must equal cardinality".into());
            }
            if widths
                .iter()
                .any(|&width| width == 0 || width > MAX_VALUE_WIDTH)
            {
                return Err(format!(
                    "distinct value widths must be in 1..={MAX_VALUE_WIDTH}"
                ));
            }
            if self.frequencies.is_none() {
                return Err("distinct value widths require a frequency histogram".into());
            }
        }
        if let Some(runs) = self.run_count {
            if runs > non_null || (non_null > 0 && runs == 0) {
                return Err("run_count must be in 1..=non-null rows for non-empty columns".into());
            }
        }
        Ok(())
    }

    pub fn analyze(&self, config: CostConfig) -> Result<Analysis, String> {
        self.validate()?;
        validate_config(config)?;

        let rows = self.row_count;
        let non_null = non_null_rows(rows, self.null_fraction);
        let null_bitmap = rows.div_ceil(8);
        let bit_width = if self.cardinality <= 1 {
            0
        } else {
            64 - (self.cardinality - 1).leading_zeros()
        };

        let frequencies = self.frequencies.as_deref();
        let widths = self.distinct_value_widths_bytes.as_deref();
        let plain_payload = if let (Some(freq), Some(value_widths)) = (frequencies, widths) {
            freq.iter()
                .zip(value_widths)
                .try_fold(0u128, |sum, (&count, &width)| {
                    add(sum, multiply(u128::from(count), u128::from(width))?)
                })?
        } else {
            multiply(u128::from(non_null), u128::from(self.value_width_bytes))?
        };
        let dictionary_payload = if let Some(value_widths) = widths {
            value_widths
                .iter()
                .try_fold(0u128, |sum, &width| add(sum, u128::from(width)))?
        } else {
            multiply(
                u128::from(self.cardinality),
                u128::from(self.value_width_bytes),
            )?
        };
        let index_payload = ceil_div(multiply(u128::from(non_null), u128::from(bit_width))?, 8)?;
        let plain_unaligned = add(
            add(plain_payload, u128::from(null_bitmap))?,
            u128::from(config.metadata_bytes),
        )?;
        let dictionary_unaligned = add(
            add(
                add(dictionary_payload, index_payload)?,
                u128::from(null_bitmap),
            )?,
            multiply(u128::from(config.metadata_bytes), 2)?,
        )?;

        let (rle_numerator, rle_denominator, runs_numerator, runs_denominator, run_source) =
            rle_model(self, non_null, plain_payload, config.run_length_bytes)?;
        let rle_payload = ceil_div(rle_numerator, rle_denominator)?;
        let rle_unaligned = add(
            add(rle_payload, u128::from(null_bitmap))?,
            u128::from(config.metadata_bytes),
        )?;

        let plain = EncodingEstimate {
            bytes: aligned(plain_unaligned, config.alignment_bytes)?,
            decode_work: non_null as f64 * config.decode_work_per_value,
        };
        let dictionary_decode_work = non_null as f64
            * (config.decode_work_per_value
                + config.dictionary_lookup_work
                + config.dictionary_index_decode_work)
            + self.cardinality as f64 * config.decode_work_per_value;
        let dictionary = EncodingEstimate {
            bytes: aligned(dictionary_unaligned, config.alignment_bytes)?,
            decode_work: dictionary_decode_work,
        };
        let estimated_runs = runs_numerator as f64 / runs_denominator as f64;
        let run_length = EncodingEstimate {
            bytes: aligned(rle_unaligned, config.alignment_bytes)?,
            decode_work: non_null as f64 * config.decode_work_per_value
                + estimated_runs * config.run_length_decode_work_per_run,
        };

        if !plain.decode_work.is_finite()
            || !dictionary.decode_work.is_finite()
            || !run_length.decode_work.is_finite()
        {
            return Err("estimated decode work overflow".into());
        }

        let dictionary_delta = byte_delta(plain.bytes, dictionary.bytes);
        let run_delta = byte_delta(plain.bytes, run_length.bytes);
        let candidates = [
            ("plain", plain.bytes, 0u8),
            ("dictionary", dictionary.bytes, 1u8),
            ("run_length", run_length.bytes, 2u8),
        ];
        let recommendation = candidates
            .iter()
            .min_by_key(|(_, bytes, stable_order)| (*bytes, *stable_order))
            .map(|(name, _, _)| (*name).to_string())
            .ok_or_else(|| "no encoding candidates".to_string())?;
        let explanation = format_explanation(
            &recommendation,
            &plain,
            &dictionary,
            &run_length,
            &dictionary_delta,
            &run_delta,
            bit_width,
            self.cardinality,
            estimated_runs,
            run_source,
        );

        Ok(Analysis {
            name: self.name.clone(),
            rows,
            non_null_rows: non_null,
            null_bitmap_bytes: null_bitmap,
            bit_width,
            estimated_runs,
            run_count_assumption: run_source.to_string(),
            plain,
            dictionary,
            run_length,
            dictionary_delta_vs_plain: dictionary_delta,
            run_length_delta_vs_plain: run_delta,
            recommendation,
            explanation,
        })
    }
}

fn rle_model(
    stats: &ColumnStats,
    non_null: u64,
    plain_payload: u128,
    run_length_bytes: u64,
) -> Result<(u128, u128, u128, u128, &'static str), String> {
    if non_null == 0 {
        return Ok((0, 1, 0, 1, "empty_column"));
    }

    if let Some(run_count) = stats.run_count {
        let payload = add(
            multiply(u128::from(run_count), u128::from(run_length_bytes))?,
            ceil_div(
                multiply(u128::from(run_count), plain_payload)?,
                u128::from(non_null),
            )?,
        )?;
        return Ok((payload, 1, u128::from(run_count), 1, "observed_run_count"));
    }

    if let Some(frequencies) = stats.frequencies.as_deref() {
        let n = u128::from(non_null);
        let mut runs_numerator = 0u128;
        let mut payload_numerator = 0u128;
        for (index, &frequency) in frequencies.iter().enumerate() {
            let f = u128::from(frequency);
            let start = f;
            let transitions = multiply(f, n - f)?;
            let category_runs = add(start, transitions)?;
            runs_numerator = add(runs_numerator, category_runs)?;
            let width = stats
                .distinct_value_widths_bytes
                .as_ref()
                .map_or(stats.value_width_bytes, |widths| widths[index]);
            payload_numerator = add(
                payload_numerator,
                multiply(category_runs, u128::from(width))?,
            )?;
        }
        payload_numerator = add(
            payload_numerator,
            multiply(runs_numerator, u128::from(run_length_bytes))?,
        )?;
        return Ok((
            payload_numerator,
            n,
            runs_numerator,
            n,
            "randomized_order_expectation_from_frequency_histogram",
        ));
    }

    // Without ordering or frequency information, assume the worst case: every
    // value starts a new run.
    let runs = u128::from(non_null);
    let payload = multiply(
        runs,
        add(
            u128::from(stats.value_width_bytes),
            u128::from(run_length_bytes),
        )?,
    )?;
    Ok((payload, 1, runs, 1, "one_run_per_non_null_row_upper_bound"))
}

fn byte_delta(plain_bytes: u64, candidate_bytes: u64) -> ByteDelta {
    if candidate_bytes < plain_bytes {
        ByteDelta {
            savings_bytes: plain_bytes - candidate_bytes,
            extra_bytes: 0,
        }
    } else {
        ByteDelta {
            savings_bytes: 0,
            extra_bytes: candidate_bytes - plain_bytes,
        }
    }
}

fn delta_phrase(name: &str, delta: &ByteDelta) -> String {
    if delta.savings_bytes > 0 {
        format!("{name} saves {} bytes versus plain", delta.savings_bytes)
    } else if delta.extra_bytes > 0 {
        format!("{name} costs {} bytes more than plain", delta.extra_bytes)
    } else {
        format!("{name} ties plain on bytes")
    }
}

#[allow(clippy::too_many_arguments)]
fn format_explanation(
    recommendation: &str,
    plain: &EncodingEstimate,
    dictionary: &EncodingEstimate,
    run_length: &EncodingEstimate,
    dictionary_delta: &ByteDelta,
    run_delta: &ByteDelta,
    bit_width: u32,
    cardinality: u64,
    estimated_runs: f64,
    run_source: &str,
) -> String {
    let dictionary_vs_run = if dictionary.bytes < run_length.bytes {
        format!(
            "dictionary saves {} bytes versus run_length",
            run_length.bytes - dictionary.bytes
        )
    } else if dictionary.bytes > run_length.bytes {
        format!(
            "dictionary costs {} bytes more than run_length",
            dictionary.bytes - run_length.bytes
        )
    } else {
        "dictionary ties run_length on bytes".to_string()
    };
    let decision = match recommendation {
        "plain" => format!("plain is smallest at {} bytes", plain.bytes),
        "dictionary" => format!("dictionary is smallest at {} bytes", dictionary.bytes),
        _ => format!("run_length is smallest at {} bytes", run_length.bytes),
    };
    format!(
        "{decision}; {}; {}; dictionary uses {bit_width} bits per index for cardinality {cardinality}; run_length estimates {estimated_runs:.2} runs using {run_source}; {dictionary_vs_run}",
        delta_phrase("dictionary", dictionary_delta),
        delta_phrase("run_length", run_delta),
    )
}

pub fn analyze_workload(
    columns: &[ColumnStats],
    config: CostConfig,
) -> Result<Vec<Analysis>, String> {
    validate_config(config)?;
    if columns.is_empty() || columns.len() > MAX_WORKLOAD_COLUMNS {
        return Err(format!(
            "columns must contain 1..={MAX_WORKLOAD_COLUMNS} entries"
        ));
    }
    let mut names = BTreeSet::new();
    let mut out = Vec::with_capacity(columns.len());
    for column in columns {
        if !names.insert(column.name.as_str()) {
            return Err(format!("duplicate column name: {}", column.name));
        }
        out.push(column.analyze(config)?);
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub fn aggregate_workload(analyses: &[Analysis]) -> Result<AggregateAnalysis, String> {
    if analyses.is_empty() {
        return Err("cannot aggregate an empty workload".into());
    }
    let mut plain_bytes = 0u64;
    let mut dictionary_bytes = 0u64;
    let mut run_length_bytes = 0u64;
    let mut plain_decode_work = 0.0;
    let mut dictionary_decode_work = 0.0;
    let mut run_length_decode_work = 0.0;
    for analysis in analyses {
        plain_bytes = plain_bytes
            .checked_add(analysis.plain.bytes)
            .ok_or("aggregate size overflow")?;
        dictionary_bytes = dictionary_bytes
            .checked_add(analysis.dictionary.bytes)
            .ok_or("aggregate size overflow")?;
        run_length_bytes = run_length_bytes
            .checked_add(analysis.run_length.bytes)
            .ok_or("aggregate size overflow")?;
        plain_decode_work += analysis.plain.decode_work;
        dictionary_decode_work += analysis.dictionary.decode_work;
        run_length_decode_work += analysis.run_length.decode_work;
    }
    if !plain_decode_work.is_finite()
        || !dictionary_decode_work.is_finite()
        || !run_length_decode_work.is_finite()
    {
        return Err("aggregate decode work overflow".into());
    }
    let candidates = [
        ("plain", plain_bytes, 0u8),
        ("dictionary", dictionary_bytes, 1u8),
        ("run_length", run_length_bytes, 2u8),
    ];
    let recommendation = candidates
        .iter()
        .min_by_key(|(_, bytes, stable_order)| (*bytes, *stable_order))
        .map(|(name, _, _)| (*name).to_string())
        .ok_or_else(|| "no aggregate encoding candidates".to_string())?;
    let explanation = format!(
        "{recommendation} has the lowest total encoded size across {} columns (plain {plain_bytes} bytes, dictionary {dictionary_bytes} bytes, run_length {run_length_bytes} bytes); ties prefer plain, then dictionary, then run_length",
        analyses.len()
    );
    Ok(AggregateAnalysis {
        column_count: analyses.len(),
        plain_bytes,
        dictionary_bytes,
        run_length_bytes,
        plain_decode_work,
        dictionary_decode_work,
        run_length_decode_work,
        recommendation,
        explanation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(name: &str, rows: u64, cardinality: u64, width: u64) -> ColumnStats {
        ColumnStats {
            name: name.into(),
            row_count: rows,
            cardinality,
            value_width_bytes: width,
            null_fraction: 0.0,
            frequencies: None,
            distinct_value_widths_bytes: None,
            run_count: None,
        }
    }

    #[test]
    fn hand_calculated_costs_cover_low_high_and_skew() {
        let cfg = CostConfig::default();
        let low = stats("low", 1000, 2, 4).analyze(cfg).unwrap();
        assert_eq!(low.plain.bytes, 4144); // 4,000 values + 125 null bits + 16 metadata, aligned.
        assert_eq!(low.dictionary.bytes, 296); // 8 values + 125 packed ids + 125 null bits + 32 metadata.
        assert_eq!(low.bit_width, 1);
        assert_eq!(low.recommendation, "dictionary");

        let high = stats("high", 1000, 1000, 4).analyze(cfg).unwrap();
        assert_eq!(high.plain.bytes, 4144);
        assert!(high.dictionary.bytes > high.plain.bytes);
        assert_eq!(high.recommendation, "plain");

        let mut skew = stats("skew", 1000, 2, 64);
        skew.frequencies = Some(vec![999, 1]);
        let result = skew.analyze(cfg).unwrap();
        assert!((result.estimated_runs - 2.998).abs() < 0.000_001);
        assert_eq!(result.run_length.bytes, 360); // ceil(2.998 * 72) + bitmap/metadata, aligned.
        assert_eq!(result.recommendation, "run_length");
        assert!(result.explanation.contains("randomized_order_expectation"));
    }

    #[test]
    fn validates_nulls_histograms_widths_runs_and_checked_bounds() {
        let mut all_null = stats("all_null", 10, 0, 4);
        all_null.null_fraction = 1.0;
        assert_eq!(
            all_null
                .analyze(CostConfig::default())
                .unwrap()
                .non_null_rows,
            0
        );

        let mut invalid = stats("x", 10, 2, 4);
        invalid.frequencies = Some(vec![3, 3]);
        assert!(invalid.analyze(CostConfig::default()).is_err());
        invalid.frequencies = Some(vec![5, 5]);
        invalid.distinct_value_widths_bytes = Some(vec![4]);
        assert!(invalid.validate().is_err());

        let oversized = stats("x", MAX_ROWS + 1, 1, 4);
        assert!(oversized.analyze(CostConfig::default()).is_err());
        let mut bad_runs = stats("x", 10, 1, 4);
        bad_runs.run_count = Some(11);
        assert!(bad_runs.validate().is_err());
        let bad_config = CostConfig {
            alignment_bytes: 0,
            ..CostConfig::default()
        };
        assert!(stats("x", 10, 1, 4).analyze(bad_config).is_err());
    }

    #[test]
    fn variable_width_histogram_and_observed_order_change_costs() {
        let mut column = stats("mixed", 10, 2, 4);
        column.frequencies = Some(vec![9, 1]);
        column.distinct_value_widths_bytes = Some(vec![2, 20]);
        let expected_order = column.analyze(CostConfig::default()).unwrap();
        assert_eq!(expected_order.plain.bytes, 56); // 9*2 + 1*20 + 2 null bytes + metadata.
        column.run_count = Some(2);
        let observed_order = column.analyze(CostConfig::default()).unwrap();
        assert_eq!(observed_order.run_count_assumption, "observed_run_count");
        assert!(observed_order.run_length.bytes < expected_order.run_length.bytes);
    }

    #[test]
    fn aggregate_is_sorted_and_recommends_by_total_bytes() {
        let result = analyze_workload(
            &[stats("z", 10, 1, 4), stats("a", 10, 1, 4)],
            CostConfig::default(),
        )
        .unwrap();
        assert_eq!(result[0].name, "a");
        let aggregate = aggregate_workload(&result).unwrap();
        assert_eq!(aggregate.column_count, 2);
        assert_eq!(aggregate.recommendation, "dictionary");
    }
}
