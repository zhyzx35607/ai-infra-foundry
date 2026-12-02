use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_ROWS: u64 = 1_000_000_000;
pub const MAX_CARDINALITY: u64 = 100_000_000;
pub const MAX_VALUE_WIDTH: u64 = 1_048_576;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnStats {
    pub name: String,
    pub row_count: u64,
    pub cardinality: u64,
    pub value_width_bytes: u64,
    #[serde(default)]
    pub null_fraction: f64,
    #[serde(default)]
    pub frequencies: Option<Vec<u64>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostConfig {
    #[serde(default = "default_metadata")]
    pub metadata_bytes: u64,
    #[serde(default = "default_alignment")]
    pub alignment_bytes: u64,
    #[serde(default = "default_decode")]
    pub decode_work_per_value: f64,
    #[serde(default = "default_lookup")]
    pub dictionary_lookup_work: f64,
}

const fn default_metadata() -> u64 {
    16
}
const fn default_alignment() -> u64 {
    8
}
const fn default_decode() -> f64 {
    1.0
}
const fn default_lookup() -> f64 {
    0.25
}

impl Default for CostConfig {
    fn default() -> Self {
        Self {
            metadata_bytes: default_metadata(),
            alignment_bytes: default_alignment(),
            decode_work_per_value: default_decode(),
            dictionary_lookup_work: default_lookup(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct EncodingEstimate {
    pub bytes: u64,
    pub decode_work: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Analysis {
    pub name: String,
    pub rows: u64,
    pub non_null_rows: u64,
    pub bit_width: u32,
    pub plain: EncodingEstimate,
    pub dictionary: EncodingEstimate,
    pub run_length: EncodingEstimate,
    pub recommendation: String,
    pub explanation: String,
}

fn aligned(n: u128, alignment: u64) -> Result<u64, String> {
    let a = alignment as u128;
    let v = n.checked_add(a - 1).ok_or("size overflow")? / a * a;
    u64::try_from(v).map_err(|_| "estimated size exceeds u64".to_string())
}

impl ColumnStats {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || self.name.len() > 256 {
            return Err("name must contain 1..=256 bytes".into());
        }
        if self.row_count == 0 || self.row_count > MAX_ROWS {
            return Err(format!("row_count must be in 1..={MAX_ROWS}"));
        }
        if self.cardinality == 0 || self.cardinality > MAX_CARDINALITY {
            return Err(format!("cardinality must be in 1..={MAX_CARDINALITY}"));
        }
        if self.value_width_bytes == 0 || self.value_width_bytes > MAX_VALUE_WIDTH {
            return Err(format!(
                "value_width_bytes must be in 1..={MAX_VALUE_WIDTH}"
            ));
        }
        if !self.null_fraction.is_finite() || !(0.0..=1.0).contains(&self.null_fraction) {
            return Err("null_fraction must be finite and in [0, 1]".into());
        }
        let non_null = ((self.row_count as f64) * (1.0 - self.null_fraction)).round() as u64;
        if self.cardinality > non_null {
            return Err("cardinality cannot exceed non-null row count".into());
        }
        if let Some(freq) = &self.frequencies {
            if freq.len() as u64 != self.cardinality {
                return Err("frequency histogram length must equal cardinality".into());
            }
            if freq.contains(&0) {
                return Err("frequency histogram entries must be positive".into());
            }
            let sum = freq
                .iter()
                .try_fold(0u64, |a, &b| a.checked_add(b))
                .ok_or("frequency histogram sum overflow")?;
            if sum != non_null {
                return Err(format!(
                    "frequency histogram sums to {sum}; expected {non_null} non-null rows"
                ));
            }
        }
        Ok(())
    }

    pub fn analyze(&self, config: CostConfig) -> Result<Analysis, String> {
        self.validate()?;
        if config.alignment_bytes == 0
            || !config.decode_work_per_value.is_finite()
            || config.decode_work_per_value < 0.0
            || !config.dictionary_lookup_work.is_finite()
            || config.dictionary_lookup_work < 0.0
        {
            return Err(
                "alignment must be positive and decode work values finite and non-negative".into(),
            );
        }
        let rows = self.row_count;
        let non_null = ((rows as f64) * (1.0 - self.null_fraction)).round() as u64;
        let bits = if self.cardinality <= 1 {
            0
        } else {
            64 - (self.cardinality - 1).leading_zeros()
        };
        let id_bytes = (non_null as u128 * bits as u128).div_ceil(8);
        let plain_data = non_null as u128 * self.value_width_bytes as u128;
        let dict_data = self.cardinality as u128 * self.value_width_bytes as u128 + id_bytes;
        let plain_bytes = aligned(
            plain_data + config.metadata_bytes as u128,
            config.alignment_bytes,
        )?;
        let dict_bytes = aligned(
            dict_data + config.metadata_bytes as u128 * 2,
            config.alignment_bytes,
        )?;
        let (runs, rle_data) = if self.frequencies.is_some() {
            // Sorted frequencies give the minimum and maximum possible run count; absent order details, use the conservative maximum.
            let runs = non_null;
            (runs, runs as u128 * (self.value_width_bytes as u128 + 8))
        } else {
            (
                non_null,
                non_null as u128 * (self.value_width_bytes as u128 + 8),
            )
        };
        let rle_bytes = aligned(
            rle_data + config.metadata_bytes as u128,
            config.alignment_bytes,
        )?;
        let plain = EncodingEstimate {
            bytes: plain_bytes,
            decode_work: non_null as f64 * config.decode_work_per_value,
        };
        let dictionary = EncodingEstimate {
            bytes: dict_bytes,
            decode_work: non_null as f64
                * (config.decode_work_per_value + config.dictionary_lookup_work)
                + self.cardinality as f64 * config.decode_work_per_value,
        };
        let run_length = EncodingEstimate {
            bytes: rle_bytes,
            decode_work: non_null as f64 * config.decode_work_per_value
                + runs as f64 * config.decode_work_per_value,
        };
        let choices = [
            ("plain", plain.bytes),
            ("dictionary", dictionary.bytes),
            ("run_length", run_length.bytes),
        ];
        let best = choices.iter().min_by_key(|x| x.1).expect("three encodings");
        let recommendation = best.0.to_string();
        let explanation = match recommendation.as_str() {
            "dictionary" => format!("dictionary saves {} bytes ({:.1}%) versus plain; {} bits per non-null row for {} distinct values", plain.bytes - dictionary.bytes, 100.0 * (plain.bytes - dictionary.bytes) as f64 / plain.bytes.max(1) as f64, bits, self.cardinality),
            "run_length" => format!("run-length saves {} bytes versus plain under the conservative one-run-per-row ordering bound", plain.bytes.saturating_sub(run_length.bytes)),
            _ => format!("plain is smallest; dictionary {} bytes and run-length {} bytes versus plain {}", dictionary.bytes, run_length.bytes, plain.bytes),
        };
        Ok(Analysis {
            name: self.name.clone(),
            rows,
            non_null_rows: non_null,
            bit_width: bits,
            plain,
            dictionary,
            run_length,
            recommendation,
            explanation,
        })
    }
}

pub fn analyze_workload(
    columns: &[ColumnStats],
    config: CostConfig,
) -> Result<Vec<Analysis>, String> {
    let mut names = BTreeMap::new();
    let mut out = Vec::with_capacity(columns.len());
    for column in columns {
        if names.insert(&column.name, ()).is_some() {
            return Err(format!("duplicate column name: {}", column.name));
        }
        out.push(column.analyze(config)?);
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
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
        }
    }
    #[test]
    fn hand_calculated_costs_cover_low_high_and_skew() {
        let cfg = CostConfig::default();
        let low = stats("low", 1000, 2, 4).analyze(cfg).unwrap();
        assert_eq!(
            (
                low.plain.bytes,
                low.dictionary.bytes,
                low.run_length.bytes,
                low.bit_width
            ),
            (4016, 168, 12016, 1)
        );
        assert_eq!(low.recommendation, "dictionary");
        let high = stats("high", 1000, 1000, 4).analyze(cfg).unwrap();
        assert!(high.dictionary.bytes > high.plain.bytes);
        assert_eq!(high.recommendation, "plain");
        let skew = ColumnStats {
            name: "skew".into(),
            row_count: 100,
            cardinality: 2,
            value_width_bytes: 4,
            null_fraction: 0.0,
            frequencies: Some(vec![99, 1]),
        };
        let result = skew.analyze(cfg).unwrap();
        assert_eq!(result.dictionary.bytes, 56);
        assert_eq!(result.run_length.bytes, 1216);
    }
    #[test]
    fn rejects_invalid_and_oversized_inputs_and_sorts_workload() {
        let mut invalid = stats("x", 10, 2, 4);
        invalid.frequencies = Some(vec![3, 3]);
        assert!(invalid.analyze(CostConfig::default()).is_err());
        let oversized = stats("x", MAX_ROWS + 1, 1, 4);
        assert!(oversized.analyze(CostConfig::default()).is_err());
        let result = analyze_workload(
            &[stats("z", 10, 1, 4), stats("a", 10, 1, 4)],
            CostConfig::default(),
        )
        .unwrap();
        assert_eq!(result[0].name, "a");
    }
}
