use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Tensor {
    pub schema_version: u32,
    pub name: String,
    #[serde(default)]
    pub shared_weight: Option<String>,
    pub shape: Vec<u64>,
    pub dtype: String,
    #[serde(default)]
    pub quantization: Option<Quantization>,
    #[serde(default)]
    pub observed_range: Option<ObservedRange>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Quantization {
    pub scales: Vec<f64>,
    pub zero_points: Vec<i64>,
    #[serde(default)]
    pub axis: Option<i64>,
    #[serde(default)]
    pub storage_dtype: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ObservedRange {
    pub min: f64,
    pub max: f64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Policy {
    #[serde(default)]
    pub require_quantization: bool,
    #[serde(default)]
    pub max_abs_range: Option<f64>,
    #[serde(default)]
    pub allowed_storage_dtypes: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub tensor: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub tensors_scanned: usize,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn audit(tensors: &[Tensor], policy: &Policy) -> Report {
    let mut diagnostics = Vec::new();
    let mut names = BTreeSet::new();
    let mut shared: BTreeMap<&str, (&Tensor, &Quantization)> = BTreeMap::new();
    for t in tensors {
        if !names.insert(&t.name) {
            push(
                &mut diagnostics,
                "DUPLICATE_TENSOR",
                Severity::Error,
                &t.name,
                "tensor name occurs more than once",
            );
        }
        if t.schema_version != SCHEMA_VERSION {
            push(
                &mut diagnostics,
                "SCHEMA_VERSION_UNSUPPORTED",
                Severity::Error,
                &t.name,
                format!("schema version {} is unsupported", t.schema_version),
            );
        }
        let elements = t
            .shape
            .iter()
            .try_fold(1u128, |n, d| n.checked_mul(u128::from(*d)));
        if elements.is_none() {
            push(
                &mut diagnostics,
                "SHAPE_OVERFLOW",
                Severity::Error,
                &t.name,
                "shape element count exceeds the supported range",
            );
        }
        if t.shape.contains(&0) {
            push(
                &mut diagnostics,
                "EMPTY_TENSOR",
                Severity::Warning,
                &t.name,
                "tensor has a zero-length dimension",
            );
        }
        match &t.quantization {
            None if policy.require_quantization => push(
                &mut diagnostics,
                "QUANTIZATION_MISSING",
                Severity::Error,
                &t.name,
                "quantization metadata is required by policy",
            ),
            None => (),
            Some(q) => {
                if q.scales.is_empty() {
                    push(
                        &mut diagnostics,
                        "SCALE_MISSING",
                        Severity::Error,
                        &t.name,
                        "quantization scales must not be empty",
                    );
                }
                if q.zero_points.is_empty() {
                    push(
                        &mut diagnostics,
                        "ZERO_POINT_MISSING",
                        Severity::Error,
                        &t.name,
                        "zero points must not be empty",
                    );
                }
                for s in &q.scales {
                    if !s.is_finite() || *s <= 0.0 {
                        push(
                            &mut diagnostics,
                            "SCALE_INVALID",
                            Severity::Error,
                            &t.name,
                            "scales must be finite and greater than zero",
                        );
                        break;
                    }
                }
                match q.axis {
                    None => {
                        if q.scales.len() != 1 || q.zero_points.len() != 1 {
                            push(
                                &mut diagnostics,
                                "PER_TENSOR_CARDINALITY",
                                Severity::Error,
                                &t.name,
                                "per-tensor quantization requires exactly one scale and zero point",
                            );
                        }
                    }
                    Some(axis) => {
                        let rank = t.shape.len() as i64;
                        let normalized = if axis < 0 {
                            axis.checked_add(rank)
                        } else {
                            Some(axis)
                        };
                        match normalized.and_then(|a| {
                            usize::try_from(a)
                                .ok()
                                .filter(|a| *a < t.shape.len())
                                .map(|a| (a, a))
                        }) {
                            None => push(
                                &mut diagnostics,
                                "AXIS_OUT_OF_RANGE",
                                Severity::Error,
                                &t.name,
                                format!("axis {axis} is invalid for rank {}", t.shape.len()),
                            ),
                            Some((_, a)) => {
                                let expected = usize::try_from(t.shape[a]).ok();
                                if expected != Some(q.scales.len())
                                    || expected != Some(q.zero_points.len())
                                {
                                    push(&mut diagnostics, "PER_AXIS_CARDINALITY", Severity::Error, &t.name, format!("axis length {} requires matching scale and zero-point counts", t.shape[a]));
                                }
                            }
                        }
                    }
                }
                if let Some(dt) = &q.storage_dtype {
                    if !policy.allowed_storage_dtypes.is_empty()
                        && !policy.allowed_storage_dtypes.iter().any(|v| v == dt)
                    {
                        push(
                            &mut diagnostics,
                            "PRECISION_POLICY",
                            Severity::Error,
                            &t.name,
                            format!("storage dtype {dt} is not allowed by policy"),
                        );
                    }
                }
                if let Some(key) = &t.shared_weight {
                    if let Some((prior, pq)) = shared.get(key.as_str()) {
                        if !same_quantization(pq, q) {
                            push(
                                &mut diagnostics,
                                "SHARED_WEIGHT_MISMATCH",
                                Severity::Error,
                                &t.name,
                                format!(
                                    "quantization differs from tensor {} for shared weight {key}",
                                    prior.name
                                ),
                            );
                        }
                    } else {
                        shared.insert(key, (t, q));
                    }
                }
            }
        }
        if let Some(r) = &t.observed_range {
            if !r.min.is_finite() || !r.max.is_finite() || r.min > r.max {
                push(
                    &mut diagnostics,
                    "OBSERVED_RANGE_INVALID",
                    Severity::Error,
                    &t.name,
                    "observed range must be finite and min must not exceed max",
                );
            }
            if r.min == r.max {
                push(
                    &mut diagnostics,
                    "OBSERVED_RANGE_DEGENERATE",
                    Severity::Warning,
                    &t.name,
                    "observed range has identical endpoints",
                );
            }
            if policy
                .max_abs_range
                .is_some_and(|limit| r.min.abs().max(r.max.abs()) > limit)
            {
                push(
                    &mut diagnostics,
                    "RANGE_POLICY",
                    Severity::Warning,
                    &t.name,
                    "observed range exceeds the configured absolute limit",
                );
            }
            if let Some(q) = &t.quantization {
                if q.scales.iter().all(|s| s.is_finite() && *s > 0.0)
                    && r.min.is_finite()
                    && r.max.is_finite()
                {
                    let bound = q.scales.iter().copied().fold(0.0f64, f64::max) * 32768.0;
                    if r.min < -bound || r.max > bound {
                        push(
                            &mut diagnostics,
                            "RANGE_SCALE_SUSPICIOUS",
                            Severity::Warning,
                            &t.name,
                            "observed range is unusually large relative to quantization scale",
                        );
                    }
                }
            }
        }
    }
    diagnostics.sort();
    Report {
        schema_version: SCHEMA_VERSION,
        tensors_scanned: tensors.len(),
        diagnostics,
    }
}

fn same_quantization(a: &Quantization, b: &Quantization) -> bool {
    a.axis == b.axis
        && a.zero_points == b.zero_points
        && a.storage_dtype == b.storage_dtype
        && a.scales.len() == b.scales.len()
        && a.scales
            .iter()
            .zip(&b.scales)
            .all(|(x, y)| x.to_bits() == y.to_bits())
}

fn push(
    out: &mut Vec<Diagnostic>,
    code: &str,
    severity: Severity,
    tensor: &str,
    message: impl Into<String>,
) {
    out.push(Diagnostic {
        code: code.into(),
        severity,
        tensor: tensor.into(),
        message: message.into(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_axis_cardinality_shared_weights_and_deterministic_report() {
        let q = Quantization {
            scales: vec![0.5],
            zero_points: vec![0],
            axis: Some(1),
            storage_dtype: Some("i8".into()),
        };
        let make = |name: &str| Tensor {
            schema_version: 1,
            name: name.into(),
            shared_weight: Some("w".into()),
            shape: vec![2, 3],
            dtype: "f32".into(),
            quantization: Some(q.clone()),
            observed_range: None,
        };
        let tensors = vec![make("a"), make("b")];
        let report = audit(&tensors, &Policy::default());
        assert_eq!(
            report
                .diagnostics
                .iter()
                .filter(|d| d.code == "PER_AXIS_CARDINALITY")
                .count(),
            2
        );
        assert_eq!(
            serde_json::to_vec(&report).unwrap(),
            serde_json::to_vec(&audit(&tensors, &Policy::default())).unwrap()
        );
    }
}
