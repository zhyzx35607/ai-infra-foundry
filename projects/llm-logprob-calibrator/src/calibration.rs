use crate::schema::Observation;
use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};

const MIN_TEMPERATURE: f64 = 0.05;
const MAX_TEMPERATURE: f64 = 20.0;
const LOGIT_EPSILON: f64 = 1e-15;
const OPTIMIZER_STEPS: usize = 96;

/// A binary confidence calibration map using `sigmoid(logit(p) / temperature)`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemperatureMap {
    pub temperature: f64,
    pub sample_count: usize,
}

impl TemperatureMap {
    /// Fits one positive temperature by minimizing held-in Bernoulli log loss.
    /// The caller is responsible for selecting training and held-out sequences.
    pub fn fit<'a, I>(observations: I) -> Result<Self>
    where
        I: IntoIterator<Item = Observation<'a>>,
    {
        let mut logits = Vec::new();
        let mut labels = Vec::new();
        for observation in observations {
            validate_probability(observation.probability)?;
            let p = observation
                .probability
                .clamp(LOGIT_EPSILON, 1.0 - LOGIT_EPSILON);
            logits.push((p / (1.0 - p)).ln());
            labels.push(observation.correct);
        }
        ensure!(
            !logits.is_empty(),
            "cannot fit temperature on no observations"
        );

        // A constant 0.5 forecast has no identifiable temperature; preserve the
        // identity map as the canonical answer instead of choosing a bound.
        if logits.iter().all(|logit| *logit == 0.0) {
            return Ok(Self {
                temperature: 1.0,
                sample_count: logits.len(),
            });
        }

        // Binary log loss is convex in inverse temperature. Its derivative is
        // monotone, so bounded bisection finds the unique interior optimum and
        // remains well-defined when the optimum lies at either temperature cap.
        let mut left = 1.0 / MAX_TEMPERATURE;
        let mut right = 1.0 / MIN_TEMPERATURE;
        let left_gradient = temperature_gradient(&logits, &labels, left);
        let right_gradient = temperature_gradient(&logits, &labels, right);
        let inverse_temperature = if left_gradient >= 0.0 {
            left
        } else if right_gradient <= 0.0 {
            right
        } else {
            for _ in 0..OPTIMIZER_STEPS {
                let middle = (left + right) / 2.0;
                let gradient = temperature_gradient(&logits, &labels, middle);
                if gradient > 0.0 {
                    right = middle;
                } else {
                    left = middle;
                }
            }
            (left + right) / 2.0
        };
        let fitted = Self {
            temperature: 1.0 / inverse_temperature,
            sample_count: logits.len(),
        };
        fitted.validate()?;
        Ok(fitted)
    }

    pub fn apply(&self, probability: f64) -> f64 {
        if !probability.is_finite()
            || !(0.0..=1.0).contains(&probability)
            || !self.temperature.is_finite()
            || self.temperature <= 0.0
        {
            return f64::NAN;
        }
        if probability <= 0.0 {
            return 0.0;
        }
        if probability >= 1.0 {
            return 1.0;
        }
        let p = probability.clamp(LOGIT_EPSILON, 1.0 - LOGIT_EPSILON);
        sigmoid((p / (1.0 - p)).ln() / self.temperature)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.temperature.is_finite() && self.temperature > 0.0,
            "temperature must be finite and positive"
        );
        ensure!(self.sample_count > 0, "temperature map has no fit samples");
        Ok(())
    }
}

/// A monotone, piecewise-constant isotonic map. Each threshold is the upper
/// confidence boundary for the corresponding fitted block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IsotonicMap {
    pub thresholds: Vec<f64>,
    pub values: Vec<f64>,
    pub sample_count: usize,
}

impl IsotonicMap {
    /// Fits the least-squares nondecreasing map with deterministic PAV pooling.
    pub fn fit<'a, I>(observations: I) -> Result<Self>
    where
        I: IntoIterator<Item = Observation<'a>>,
    {
        let mut points = Vec::new();
        for observation in observations {
            validate_probability(observation.probability)?;
            points.push((observation.probability, u8::from(observation.correct)));
        }
        ensure!(
            !points.is_empty(),
            "cannot fit isotonic map on no observations"
        );
        points.sort_by(|a, b| a.0.total_cmp(&b.0));

        // Equal input probabilities must share one fitted value. Grouping first
        // also makes the result independent of input ordering within a tie.
        let mut groups = Vec::<Block>::new();
        for (probability, label) in &points {
            match groups.last_mut() {
                Some(last) if last.upper == *probability => {
                    last.weight += 1;
                    last.positive += usize::from(*label);
                }
                _ => groups.push(Block {
                    upper: *probability,
                    weight: 1,
                    positive: usize::from(*label),
                }),
            }
        }

        let mut pooled = Vec::<Block>::with_capacity(groups.len());
        for group in groups {
            pooled.push(group);
            while pooled.len() >= 2 {
                let n = pooled.len();
                if pooled[n - 2].mean() <= pooled[n - 1].mean() {
                    break;
                }
                let right = pooled.pop().expect("last block exists");
                let left = pooled.pop().expect("penultimate block exists");
                pooled.push(Block {
                    upper: right.upper,
                    weight: left.weight + right.weight,
                    positive: left.positive + right.positive,
                });
            }
        }

        let fitted = Self {
            thresholds: pooled.iter().map(|block| block.upper).collect(),
            values: pooled.iter().map(|block| block.mean()).collect(),
            sample_count: points.len(),
        };
        fitted.validate()?;
        Ok(fitted)
    }

    pub fn apply(&self, probability: f64) -> f64 {
        if !probability.is_finite()
            || !(0.0..=1.0).contains(&probability)
            || self.thresholds.is_empty()
        {
            return f64::NAN;
        }
        let index = self
            .thresholds
            .partition_point(|threshold| *threshold < probability);
        let index = index.min(self.values.len().saturating_sub(1));
        self.values[index]
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.thresholds.is_empty(),
            "isotonic map has no thresholds"
        );
        ensure!(
            self.thresholds.len() == self.values.len(),
            "isotonic thresholds and values have different lengths"
        );
        ensure!(self.sample_count > 0, "isotonic map has no fit samples");
        for threshold in &self.thresholds {
            ensure!(
                threshold.is_finite() && (0.0..=1.0).contains(threshold),
                "isotonic thresholds must be finite probabilities"
            );
        }
        for pair in self.thresholds.windows(2) {
            ensure!(
                pair[0] < pair[1],
                "isotonic thresholds must strictly increase"
            );
        }
        for value in &self.values {
            ensure!(
                value.is_finite() && (0.0..=1.0).contains(value),
                "isotonic values must be finite probabilities"
            );
        }
        for pair in self.values.windows(2) {
            ensure!(pair[0] <= pair[1], "isotonic values must be nondecreasing");
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Block {
    upper: f64,
    weight: usize,
    positive: usize,
}

impl Block {
    fn mean(self) -> f64 {
        self.positive as f64 / self.weight as f64
    }
}

fn validate_probability(probability: f64) -> Result<()> {
    if !probability.is_finite() || !(0.0..=1.0).contains(&probability) {
        bail!("calibration input must be a finite probability in [0, 1]");
    }
    Ok(())
}

fn temperature_gradient(logits: &[f64], labels: &[bool], inverse_temperature: f64) -> f64 {
    logits
        .iter()
        .zip(labels)
        .map(|(logit, label)| {
            let outcome = if *label { 1.0 } else { 0.0 };
            (sigmoid(logit * inverse_temperature) - outcome) * logit
        })
        .sum::<f64>()
        / logits.len() as f64
}

fn sigmoid(value: f64) -> f64 {
    if value >= 0.0 {
        1.0 / (1.0 + (-value).exp())
    } else {
        let exp = value.exp();
        exp / (1.0 + exp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{evaluate, MetricConfig};
    use crate::schema::TraceRecord;
    use std::collections::BTreeMap;

    fn trace(probabilities_and_labels: &[(f64, bool)]) -> TraceRecord {
        TraceRecord {
            schema_version: 1,
            sequence_id: "test".to_owned(),
            task: "test".to_owned(),
            metadata: BTreeMap::new(),
            tokens: probabilities_and_labels
                .iter()
                .enumerate()
                .map(
                    |(token_index, (probability, correct))| crate::schema::TokenRecord {
                        token_index: token_index as u32,
                        probability: *probability,
                        correct: *correct,
                        mask: true,
                    },
                )
                .collect(),
        }
    }

    #[test]
    fn temperature_moves_confidence_in_the_expected_direction() {
        let overconfident = trace(&[(0.9, true), (0.9, false), (0.9, false), (0.9, false)]);
        let underconfident = trace(&[(0.6, true), (0.6, true), (0.6, true), (0.6, false)]);
        let over_metrics = evaluate(overconfident.observations(), MetricConfig::default()).unwrap();
        let under_metrics =
            evaluate(underconfident.observations(), MetricConfig::default()).unwrap();
        assert!((over_metrics.nll - (-0.25 * 0.9_f64.ln() - 0.75 * 0.1_f64.ln())).abs() < 1e-12);
        assert!((over_metrics.brier_score - 0.61).abs() < 1e-12);
        assert!((over_metrics.expected_calibration_error - 0.65).abs() < 1e-12);
        assert!((under_metrics.nll - (-0.75 * 0.6_f64.ln() - 0.25 * 0.4_f64.ln())).abs() < 1e-12);
        assert!((under_metrics.brier_score - 0.21).abs() < 1e-12);
        assert!((under_metrics.expected_calibration_error - 0.15).abs() < 1e-12);
        let over_temperature = TemperatureMap::fit(overconfident.observations())
            .unwrap()
            .temperature;
        let under_temperature = TemperatureMap::fit(underconfident.observations())
            .unwrap()
            .temperature;
        assert!((over_temperature - 20.0).abs() < 1e-10);
        let expected_under_temperature = (0.6_f64 / 0.4).ln() / (0.75_f64 / 0.25).ln();
        assert!((under_temperature - expected_under_temperature).abs() < 1e-10);
    }

    #[test]
    fn temperature_is_identity_on_a_symmetric_calibrated_sample() {
        let calibrated = trace(&[
            (0.8, true),
            (0.8, true),
            (0.8, true),
            (0.8, true),
            (0.8, false),
            (0.2, true),
            (0.2, false),
            (0.2, false),
            (0.2, false),
            (0.2, false),
        ]);
        let map = TemperatureMap::fit(calibrated.observations()).unwrap();
        assert!((map.temperature - 1.0).abs() < 1e-8);
        let metrics = evaluate(calibrated.observations(), MetricConfig::default()).unwrap();
        assert!((metrics.nll - (-0.8 * 0.8_f64.ln() - 0.2 * 0.2_f64.ln())).abs() < 1e-12);
        assert!((metrics.brier_score - 0.16).abs() < 1e-12);
        assert!(metrics.expected_calibration_error < 1e-12);
        assert!(metrics.adaptive_expected_calibration_error < 1e-12);
        IsotonicMap::fit(calibrated.observations())
            .unwrap()
            .validate()
            .unwrap();
    }

    #[test]
    fn isotonic_pooling_is_monotone_and_ties_share_a_value() {
        let samples = trace(&[
            (0.1, true),
            (0.2, false),
            (0.2, true),
            (0.3, false),
            (0.4, true),
        ]);
        let map = IsotonicMap::fit(samples.observations()).unwrap();
        map.validate().unwrap();
        assert!(map.values.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(map.apply(0.2), map.apply(0.200_001));
        assert_eq!(map.apply(0.0), map.values[0]);
    }

    #[test]
    fn empty_fit_and_invalid_serialized_maps_are_rejected() {
        let empty: Vec<Observation<'static>> = Vec::new();
        assert!(TemperatureMap::fit(empty.iter().copied()).is_err());
        assert!(IsotonicMap::fit(empty.iter().copied()).is_err());
        let uninformative = trace(&[(0.5, true), (0.5, false)]);
        assert_eq!(
            TemperatureMap::fit(uninformative.observations())
                .unwrap()
                .temperature,
            1.0
        );
        let invalid = IsotonicMap {
            thresholds: vec![0.5, 0.4],
            values: vec![0.2, 0.8],
            sample_count: 2,
        };
        assert!(invalid.validate().is_err());
    }
}
