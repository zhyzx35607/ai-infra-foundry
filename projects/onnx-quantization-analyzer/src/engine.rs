//! Candidate comparison and structural layerwise error propagation.

use crate::graph;
use crate::quant::{self, Calibration, QuantizationConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tensor {
    pub name: String,
    pub shape: Vec<usize>,
    pub dtype: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub name: String,
    pub op: String,
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub outputs: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Graph {
    pub tensors: Vec<Tensor>,
    pub nodes: Vec<Node>,
}

pub type Candidate = QuantizationConfig;

#[derive(Clone, Debug, Serialize)]
pub struct TensorEstimate {
    pub tensor: String,
    pub step: f64,
    pub zero_point: i32,
    pub integer_min: i32,
    pub integer_max: i32,
    pub representable_min: f64,
    pub representable_max: f64,
    pub clipping_fraction: f64,
    pub quantization_mse: f64,
    pub clipping_mse: f64,
    /// Total expected per-element MSE, including quantization and clipping.
    pub mse: f64,
    pub rmse: f64,
    pub relative_rmse: Option<f64>,
    pub uncertainty: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct NodeEstimate {
    pub node: String,
    pub op: String,
    pub input_mse: f64,
    pub local_mse: f64,
    pub accumulated_mse: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct UnsupportedOperatorDiagnostic {
    pub node: String,
    pub op: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct CandidateReport {
    pub candidate: String,
    pub configuration: QuantizationConfig,
    pub tensors: Vec<TensorEstimate>,
    /// Per-tensor quantization estimates ranked by total per-element MSE.
    pub sensitivity: Vec<TensorEstimate>,
    pub nodes: Vec<NodeEstimate>,
    /// Sum of per-tensor mean squared errors; this is not a task-level accuracy metric.
    pub total_mse: f64,
    pub total_rmse: f64,
    pub unsupported_operators: Vec<String>,
    pub unsupported_operator_diagnostics: Vec<UnsupportedOperatorDiagnostic>,
    pub uncertainty: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub comparisons: Vec<CandidateReport>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisError(pub String);

impl std::fmt::Display for AnalysisError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AnalysisError {}

/// Analyze candidates in input order. Unordered tensor/diagnostic collections
/// use ordered maps and sets so the serialized report is reproducible.
pub fn analyze(
    graph: &Graph,
    calibration: &Calibration,
    candidates: &[Candidate],
) -> Result<Report, AnalysisError> {
    let unsupported = graph::validate_graph(graph).map_err(AnalysisError)?;
    if candidates.is_empty() {
        return Err(AnalysisError("at least one candidate is required".into()));
    }
    let tensor_names: BTreeSet<&str> = graph.tensors.iter().map(|t| t.name.as_str()).collect();
    for name in calibration.keys() {
        if !tensor_names.contains(name.as_str()) {
            return Err(AnalysisError(format!(
                "calibration references unknown tensor {name}"
            )));
        }
    }
    for stats in calibration.values() {
        quant::calibration_bounds(stats).map_err(AnalysisError)?;
    }
    let mut candidate_names = BTreeSet::new();
    for candidate in candidates {
        quant::validate_config(candidate).map_err(AnalysisError)?;
        if !candidate_names.insert(candidate.name.as_str()) {
            return Err(AnalysisError(format!(
                "duplicate candidate name: {}",
                candidate.name
            )));
        }
    }

    let mut comparisons = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        comparisons.push(analyze_candidate(
            graph,
            calibration,
            candidate,
            &unsupported,
        )?);
    }
    Ok(Report { comparisons })
}

fn analyze_candidate(
    graph: &Graph,
    calibration: &Calibration,
    candidate: &Candidate,
    unsupported: &[String],
) -> Result<CandidateReport, AnalysisError> {
    let mut estimates = Vec::new();
    let mut uncertainty = vec![
        "propagation assumes unit operator gain and independent input errors; operator Jacobians are not modeled".into(),
        "correlated errors from shared ancestors or repeated inputs can make merge estimates inaccurate".into(),
    ];
    let mut per_tensor = BTreeMap::<String, f64>::new();

    for tensor in &graph.tensors {
        let Some(stats) = calibration.get(&tensor.name) else {
            uncertainty.push(format!(
                "{}: calibration data is missing; local error is unavailable and treated as zero",
                tensor.name
            ));
            continue;
        };
        let estimate = quant::estimate_tensor(stats, candidate).map_err(|error| {
            AnalysisError(format!(
                "candidate {} tensor {}: {error}",
                candidate.name, tensor.name
            ))
        })?;
        let (observed_min, observed_max) =
            quant::calibration_bounds(stats).map_err(AnalysisError)?;
        let magnitude = observed_min.abs() / 2.0 + observed_max.abs() / 2.0;
        let rmse = estimate.total_mse.sqrt();
        let relative_rmse = if magnitude > 0.0 {
            let ratio = rmse / magnitude;
            if ratio.is_finite() {
                Some(ratio)
            } else {
                uncertainty.push(format!(
                    "{}: relative RMSE exceeds finite floating-point range",
                    tensor.name
                ));
                None
            }
        } else {
            None
        };
        for note in &estimate.uncertainty {
            uncertainty.push(format!("{}: {note}", tensor.name));
        }
        per_tensor.insert(tensor.name.clone(), estimate.total_mse);
        estimates.push(TensorEstimate {
            tensor: tensor.name.clone(),
            step: estimate.step,
            zero_point: estimate.zero_point,
            integer_min: estimate.integer_min,
            integer_max: estimate.integer_max,
            representable_min: estimate.representable_min,
            representable_max: estimate.representable_max,
            clipping_fraction: estimate.clipping_fraction,
            quantization_mse: estimate.quantization_mse,
            clipping_mse: estimate.clipping_mse,
            mse: estimate.total_mse,
            rmse,
            relative_rmse,
            uncertainty: estimate.uncertainty,
        });
    }
    estimates.sort_by(|a, b| a.tensor.cmp(&b.tensor));

    let unsupported_set: BTreeSet<&str> = unsupported.iter().map(String::as_str).collect();
    let unsupported_operator_diagnostics: Vec<_> = graph
        .nodes
        .iter()
        .filter(|node| unsupported_set.contains(node.op.as_str()))
        .map(|node| UnsupportedOperatorDiagnostic {
            node: node.name.clone(),
            op: node.op.clone(),
            message: format!(
                "operator {} has no supported error policy; unit-gain connectivity propagation is used",
                node.op
            ),
        })
        .collect();
    for diagnostic in &unsupported_operator_diagnostics {
        uncertainty.push(format!(
            "node {} ({}): unsupported operator; propagated error is an uncertain unit-gain estimate",
            diagnostic.node, diagnostic.op
        ));
    }

    let mut nodes = Vec::with_capacity(graph.nodes.len());
    let mut accumulated_by_tensor = BTreeMap::<String, f64>::new();
    let produced_tensors: BTreeSet<&str> = graph
        .nodes
        .iter()
        .flat_map(|node| node.outputs.iter().map(String::as_str))
        .collect();
    for (tensor, mse) in &per_tensor {
        if !produced_tensors.contains(tensor.as_str()) {
            accumulated_by_tensor.insert(tensor.clone(), *mse);
        }
    }
    for node in &graph.nodes {
        let input_mse = node
            .inputs
            .iter()
            .map(|name| accumulated_by_tensor.get(name).copied().unwrap_or(0.0))
            .sum::<f64>();
        let local_mse = node
            .outputs
            .iter()
            .map(|name| per_tensor.get(name).copied().unwrap_or(0.0))
            .sum::<f64>();
        let accumulated_mse = input_mse + local_mse;
        if !input_mse.is_finite() || !local_mse.is_finite() || !accumulated_mse.is_finite() {
            return Err(AnalysisError(format!(
                "candidate {} error propagation overflows at node {}",
                candidate.name, node.name
            )));
        }
        for output in &node.outputs {
            accumulated_by_tensor.insert(output.clone(), accumulated_mse);
        }
        nodes.push(NodeEstimate {
            node: node.name.clone(),
            op: node.op.clone(),
            input_mse,
            local_mse,
            accumulated_mse,
        });
    }

    let total_mse = estimates.iter().map(|estimate| estimate.mse).sum::<f64>();
    if !total_mse.is_finite() {
        return Err(AnalysisError(format!(
            "candidate {} aggregate error overflows",
            candidate.name
        )));
    }
    let mut sensitivity = estimates.clone();
    sensitivity.sort_by(|a, b| {
        b.mse
            .total_cmp(&a.mse)
            .then_with(|| a.tensor.cmp(&b.tensor))
    });
    uncertainty.sort();
    uncertainty.dedup();

    Ok(CandidateReport {
        candidate: candidate.name.clone(),
        configuration: candidate.clone(),
        tensors: estimates,
        sensitivity,
        nodes,
        total_mse,
        total_rmse: total_mse.sqrt(),
        unsupported_operators: unsupported.to_vec(),
        unsupported_operator_diagnostics,
        uncertainty,
    })
}
