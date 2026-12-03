use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

use crate::schema::Observation;

/// Controls the fixed-width reliability table and the bounded histogram used for
/// adaptive ECE and coverage-risk estimates.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct MetricConfig {
    pub bins: usize,
    pub adaptive_bins: usize,
    pub histogram_bins: usize,
}

impl Default for MetricConfig {
    fn default() -> Self {
        Self {
            bins: 15,
            adaptive_bins: 15,
            histogram_bins: 4096,
        }
    }
}

impl MetricConfig {
    fn validate(self) -> Result<()> {
        const MAX_BINS: usize = 1_000_000;
        ensure!(self.bins > 0, "bins must be positive");
        ensure!(self.adaptive_bins > 0, "adaptive_bins must be positive");
        ensure!(self.histogram_bins > 0, "histogram_bins must be positive");
        ensure!(
            self.bins <= MAX_BINS
                && self.adaptive_bins <= MAX_BINS
                && self.histogram_bins <= MAX_BINS,
            "metric bin counts may not exceed {MAX_BINS}"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReliabilityBin {
    pub lower: f64,
    pub upper: f64,
    pub count: u64,
    pub mean_confidence: Option<f64>,
    pub accuracy: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CoverageRiskPoint {
    /// Inclusive lower confidence threshold for this accepted prefix.
    pub threshold: f64,
    pub accepted: u64,
    pub coverage: f64,
    pub risk: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MetricReport {
    pub count: u64,
    /// Bernoulli negative log-likelihood for the correctness outcome.
    pub nll: f64,
    pub brier_score: f64,
    pub expected_calibration_error: f64,
    /// Equal-mass ECE estimated from `histogram_bins` bounded buckets.
    pub adaptive_expected_calibration_error: f64,
    /// `exp(nll)`; the binary-outcome perplexity corresponding to this NLL.
    pub perplexity: f64,
    pub reliability: Vec<ReliabilityBin>,
    /// Descending-confidence curve, with one point per occupied histogram bucket.
    pub coverage_risk: Vec<CoverageRiskPoint>,
}

/// Bounded-memory accumulator. NLL clips probabilities only for logarithms so
/// exact zero and one predictions produce finite, serializable reports; Brier
/// score and bin statistics use the original probability.
pub struct MetricAccumulator {
    config: MetricConfig,
    count: u64,
    nll_sum: f64,
    brier_sum: f64,
    reliability_counts: Vec<u64>,
    reliability_confidence: Vec<f64>,
    reliability_correct: Vec<f64>,
    histogram_counts: Vec<u64>,
    histogram_confidence: Vec<f64>,
    histogram_correct: Vec<f64>,
    histogram_minimum: Vec<f64>,
}

impl MetricAccumulator {
    pub fn new(config: MetricConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            config,
            count: 0,
            nll_sum: 0.0,
            brier_sum: 0.0,
            reliability_counts: vec![0; config.bins],
            reliability_confidence: vec![0.0; config.bins],
            reliability_correct: vec![0.0; config.bins],
            histogram_counts: vec![0; config.histogram_bins],
            histogram_confidence: vec![0.0; config.histogram_bins],
            histogram_correct: vec![0.0; config.histogram_bins],
            histogram_minimum: vec![f64::INFINITY; config.histogram_bins],
        })
    }

    pub fn observe(&mut self, sample: Observation<'_>) -> Result<()> {
        let p = sample.probability;
        ensure!(
            p.is_finite() && (0.0..=1.0).contains(&p),
            "probability must be finite and in [0, 1]"
        );
        self.count = self
            .count
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("observation count overflow"))?;

        // The clamp bounds worst-case log loss while retaining negligible error
        // for ordinary probabilities and keeps JSON output finite.
        const LOG_EPSILON: f64 = 1.0e-15;
        let log_p = p.clamp(LOG_EPSILON, 1.0 - LOG_EPSILON);
        let outcome = if sample.correct { 1.0 } else { 0.0 };
        let log_loss = if sample.correct {
            -log_p.ln()
        } else {
            -(1.0 - log_p).ln()
        };
        let brier = (p - outcome).powi(2);
        self.nll_sum += log_loss;
        self.brier_sum += brier;
        ensure!(
            self.nll_sum.is_finite() && self.brier_sum.is_finite(),
            "metric accumulator overflow"
        );

        let reliability_index = bucket_index(p, self.config.bins);
        add_to_bucket(
            reliability_index,
            &mut self.reliability_counts,
            &mut self.reliability_confidence,
            &mut self.reliability_correct,
            p,
            outcome,
        )?;
        let histogram_index = bucket_index(p, self.config.histogram_bins);
        add_to_bucket(
            histogram_index,
            &mut self.histogram_counts,
            &mut self.histogram_confidence,
            &mut self.histogram_correct,
            p,
            outcome,
        )?;
        self.histogram_minimum[histogram_index] = self.histogram_minimum[histogram_index].min(p);
        Ok(())
    }

    pub fn finish(self) -> Result<MetricReport> {
        ensure!(
            self.count > 0,
            "cannot evaluate an empty observation stream"
        );
        let denominator = self.count as f64;
        let reliability = self
            .reliability_counts
            .iter()
            .enumerate()
            .map(|(index, &count)| {
                let (mean_confidence, accuracy) = if count == 0 {
                    (None, None)
                } else {
                    let n = count as f64;
                    (
                        Some(self.reliability_confidence[index] / n),
                        Some(self.reliability_correct[index] / n),
                    )
                };
                ReliabilityBin {
                    lower: index as f64 / self.config.bins as f64,
                    upper: (index + 1) as f64 / self.config.bins as f64,
                    count,
                    mean_confidence,
                    accuracy,
                }
            })
            .collect::<Vec<_>>();

        let fixed_ece = reliability
            .iter()
            .filter_map(|bin| Some((bin.count as f64, bin.mean_confidence?, bin.accuracy?)))
            .map(|(count, confidence, accuracy)| {
                count / denominator * (confidence - accuracy).abs()
            })
            .sum();
        let adaptive_ece = adaptive_ece(
            self.count,
            self.config.adaptive_bins,
            &self.histogram_counts,
            &self.histogram_confidence,
            &self.histogram_correct,
        );
        let coverage_risk = coverage_risk(
            self.count,
            &self.histogram_counts,
            &self.histogram_correct,
            &self.histogram_minimum,
        );
        let nll = self.nll_sum / denominator;
        Ok(MetricReport {
            count: self.count,
            nll,
            brier_score: self.brier_sum / denominator,
            expected_calibration_error: fixed_ece,
            adaptive_expected_calibration_error: adaptive_ece,
            perplexity: nll.exp(),
            reliability,
            coverage_risk,
        })
    }
}

/// Evaluates observations in one pass with storage bounded by the configured bins.
pub fn evaluate<'a, I>(observations: I, config: MetricConfig) -> Result<MetricReport>
where
    I: IntoIterator<Item = Observation<'a>>,
{
    let mut accumulator = MetricAccumulator::new(config)?;
    for observation in observations {
        accumulator.observe(observation)?;
    }
    accumulator.finish()
}

fn bucket_index(probability: f64, bins: usize) -> usize {
    ((probability * bins as f64).floor() as usize).min(bins - 1)
}

fn add_to_bucket(
    index: usize,
    counts: &mut [u64],
    confidence: &mut [f64],
    correct: &mut [f64],
    p: f64,
    outcome: f64,
) -> Result<()> {
    counts[index] = counts[index]
        .checked_add(1)
        .ok_or_else(|| anyhow::anyhow!("bucket count overflow"))?;
    confidence[index] += p;
    correct[index] += outcome;
    ensure!(
        confidence[index].is_finite() && correct[index].is_finite(),
        "bucket accumulator overflow"
    );
    Ok(())
}

fn adaptive_ece(
    count: u64,
    requested_bins: usize,
    histogram_counts: &[u64],
    histogram_confidence: &[f64],
    histogram_correct: &[f64],
) -> f64 {
    let bins = requested_bins.min(count as usize);
    let target = count as f64 / bins as f64;
    let mut completed_count = 0.0;
    let mut group_count = 0.0;
    let mut group_confidence = 0.0;
    let mut group_correct = 0.0;
    let mut ece = 0.0;

    for (index, &source_count) in histogram_counts.iter().enumerate() {
        if source_count == 0 {
            continue;
        }
        let source_n = source_count as f64;
        let mean_confidence = histogram_confidence[index] / source_n;
        let mean_correct = histogram_correct[index] / source_n;
        let mut remaining = source_n;
        while remaining > 0.0 {
            let needed = target - group_count;
            let take = remaining.min(needed);
            group_count += take;
            group_confidence += take * mean_confidence;
            group_correct += take * mean_correct;
            remaining -= take;

            if group_count >= target - 1.0e-10 {
                ece += group_count / count as f64
                    * (group_confidence / group_count - group_correct / group_count).abs();
                completed_count += group_count;
                group_count = 0.0;
                group_confidence = 0.0;
                group_correct = 0.0;
                if completed_count >= count as f64 - 1.0e-10 {
                    break;
                }
            }
        }
    }
    if group_count > 0.0 {
        ece += group_count / count as f64
            * (group_confidence / group_count - group_correct / group_count).abs();
    }
    ece
}

fn coverage_risk(
    count: u64,
    counts: &[u64],
    correct: &[f64],
    minimum_probability: &[f64],
) -> Vec<CoverageRiskPoint> {
    let mut curve = Vec::new();
    let mut accepted = 0_u64;
    let mut errors = 0.0;
    for index in (0..counts.len()).rev() {
        if counts[index] == 0 {
            continue;
        }
        accepted += counts[index];
        errors += counts[index] as f64 - correct[index];
        curve.push(CoverageRiskPoint {
            threshold: minimum_probability[index],
            accepted,
            coverage: accepted as f64 / count as f64,
            risk: errors / accepted as f64,
        });
    }
    curve
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn observations<'a>(rows: &'a [(f64, bool)]) -> impl Iterator<Item = Observation<'a>> {
        rows.iter()
            .enumerate()
            .map(|(index, &(probability, correct))| Observation {
                sequence_id: "seq",
                task: "test",
                metadata: empty_metadata(),
                token_index: index as u32,
                probability,
                correct,
            })
    }

    fn empty_metadata() -> &'static BTreeMap<String, String> {
        static META: std::sync::OnceLock<BTreeMap<String, String>> = std::sync::OnceLock::new();
        META.get_or_init(BTreeMap::new)
    }

    #[test]
    fn computes_known_binary_scores_and_calibration_bins() {
        let rows = [(0.9, true), (0.1, false), (0.6, false), (0.4, true)];
        let report = evaluate(
            observations(&rows),
            MetricConfig {
                bins: 2,
                adaptive_bins: 2,
                histogram_bins: 10,
            },
        )
        .unwrap();
        assert_eq!(report.count, 4);
        assert!(
            (report.nll
                - (0.105_360_515_657_826_28
                    + 0.105_360_515_657_826_28
                    + 0.916_290_731_874_155
                    + 0.916_290_731_874_155)
                    / 4.0)
                .abs()
                < 1e-12
        );
        assert!((report.brier_score - 0.185).abs() < 1e-12);
        assert_eq!(
            report
                .reliability
                .iter()
                .map(|bin| bin.count)
                .collect::<Vec<_>>(),
            vec![2, 2]
        );
        assert_eq!(report.coverage_risk.last().unwrap().accepted, 4);
        assert_eq!(report.coverage_risk[0].threshold, 0.9);
        assert_eq!(report.coverage_risk[1].threshold, 0.6);
        assert!((report.perplexity - report.nll.exp()).abs() < 1e-12);
    }

    #[test]
    fn handles_exact_endpoints_and_rejects_empty_or_invalid_inputs() {
        let rows = [(0.0, false), (1.0, true)];
        let report = evaluate(observations(&rows), MetricConfig::default()).unwrap();
        assert!(report.nll.is_finite());
        assert_eq!(report.brier_score, 0.0);
        assert!(evaluate(std::iter::empty(), MetricConfig::default()).is_err());
        let mut accumulator = MetricAccumulator::new(MetricConfig::default()).unwrap();
        let invalid = Observation {
            sequence_id: "s",
            task: "t",
            metadata: empty_metadata(),
            token_index: 0,
            probability: f64::NAN,
            correct: true,
        };
        assert!(accumulator.observe(invalid).is_err());
    }
}
