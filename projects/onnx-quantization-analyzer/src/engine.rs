//! Deterministic, data-only quantization error estimates for bounded ONNX graphs.
//!
//! Histogram entries are representative values with occurrence counts. The
//! estimator treats each entry as a point mass; absent histograms use the
//! calibration interval and the standard uniform quantization-noise model.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Tensor {
    pub name: String,
    pub shape: Vec<usize>,
    pub dtype: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Node {
    pub name: String,
    pub op: String,
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub outputs: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Graph {
    pub tensors: Vec<Tensor>,
    pub nodes: Vec<Node>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HistogramBin {
    pub value: f64,
    pub count: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TensorStats {
    pub min: f64,
    pub max: f64,
    #[serde(default)]
    pub histogram: Vec<HistogramBin>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Candidate {
    pub name: String,
    pub bits: u8,
    pub symmetric: bool,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TensorEstimate {
    pub tensor: String,
    pub step: f64,
    pub quant_min: i64,
    pub quant_max: i64,
    pub mse: f64,
    pub rmse: f64,
    pub relative_rmse: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct NodeEstimate {
    pub node: String,
    pub op: String,
    pub local_mse: f64,
    pub accumulated_mse: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct CandidateReport {
    pub candidate: String,
    pub tensors: Vec<TensorEstimate>,
    pub sensitivity: Vec<TensorEstimate>,
    pub nodes: Vec<NodeEstimate>,
    pub total_mse: f64,
    pub total_rmse: f64,
    pub unsupported_operators: Vec<String>,
    pub uncertainty: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub comparisons: Vec<CandidateReport>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisError(pub String);

impl std::fmt::Display for AnalysisError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AnalysisError {}

/// Analyze candidates in input order; tensor and diagnostic lists are sorted
/// where order has no semantic meaning, making JSON output reproducible.
pub fn analyze(
    graph: &Graph,
    calibration: &BTreeMap<String, TensorStats>,
    candidates: &[Candidate],
) -> Result<Report, AnalysisError> {
    validate_graph(graph)?;
    if candidates.is_empty() {
        return Err(AnalysisError("at least one candidate is required".into()));
    }
    for (name, stats) in calibration {
        validate_stats(name, stats)?;
    }
    let mut comparisons = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        validate_candidate(candidate)?;
        comparisons.push(analyze_candidate(graph, calibration, candidate)?);
    }
    Ok(Report { comparisons })
}

fn validate_graph(graph: &Graph) -> Result<(), AnalysisError> {
    const MAX_TENSORS: usize = 100_000;
    const MAX_NODES: usize = 100_000;
    const MAX_RANK: usize = 16;
    const MAX_DIMENSION: usize = 1_000_000_000;
    if graph.tensors.len() > MAX_TENSORS || graph.nodes.len() > MAX_NODES {
        return Err(AnalysisError("graph exceeds tensor or node limit (100000)".into()));
    }
    let mut tensors = BTreeSet::new();
    for t in &graph.tensors {
        if t.name.is_empty() || !tensors.insert(t.name.as_str()) {
            return Err(AnalysisError(format!("empty or duplicate tensor name: {}", t.name)));
        }
        if t.shape.len() > MAX_RANK || t.shape.contains(&0) || t.shape.iter().any(|&d| d > MAX_DIMENSION) {
            return Err(AnalysisError(format!("tensor {} has zero or unbounded dimension", t.name)));
        }
        if !matches!(t.dtype.to_ascii_uppercase().as_str(), "FLOAT" | "FLOAT32" | "FLOAT16" | "BFLOAT16" | "DOUBLE" | "FLOAT64" | "INT8" | "UINT8" | "INT16" | "UINT16" | "INT32" | "UINT32" | "INT64" | "UINT64" | "BOOL") {
            return Err(AnalysisError(format!("tensor {} has unsupported dtype {}", t.name, t.dtype)));
        }
    }
    let mut node_names = BTreeSet::new();
    let mut producers = BTreeMap::<&str, usize>::new();
    for (index, n) in graph.nodes.iter().enumerate() {
        if n.name.is_empty() || !node_names.insert(n.name.as_str()) {
            return Err(AnalysisError(format!("empty or duplicate node name: {}", n.name)));
        }
        if n.outputs.is_empty() {
            return Err(AnalysisError(format!("node {} has no outputs", n.name)));
        }
        for name in n.inputs.iter().chain(n.outputs.iter()) {
            if !tensors.contains(name.as_str()) {
                return Err(AnalysisError(format!("node {} references unknown tensor {}", n.name, name)));
            }
        }
        for output in &n.outputs {
            if producers.insert(output, index).is_some() {
                return Err(AnalysisError(format!("tensor {output} has multiple producers")));
            }
        }
    }
    for (index, n) in graph.nodes.iter().enumerate() {
        for input in &n.inputs {
            if producers.get(input.as_str()).is_some_and(|&producer| producer >= index) {
                return Err(AnalysisError(format!("node {} is not in topological order for tensor {input}", n.name)));
            }
        }
    }
    Ok(())
}

fn validate_stats(name: &str, s: &TensorStats) -> Result<(), AnalysisError> {
    if !s.min.is_finite() || !s.max.is_finite() || s.min > s.max {
        return Err(AnalysisError(format!("invalid calibration bounds for {name}")));
    }
    if s.histogram.len() > 1_000_000 {
        return Err(AnalysisError(format!("histogram for {name} exceeds 1000000 bins")));
    }
    let mut total_count = 0_u64;
    for bin in &s.histogram {
        if !bin.value.is_finite() || bin.value < s.min || bin.value > s.max || bin.count == 0 {
            return Err(AnalysisError(format!("invalid histogram entry for {name}")));
        }
        total_count = total_count.checked_add(bin.count).ok_or_else(|| AnalysisError(format!("histogram count overflow for {name}")))?;
    }
    Ok(())
}

fn validate_candidate(c: &Candidate) -> Result<(), AnalysisError> {
    if c.name.is_empty() || !(2..=16).contains(&c.bits) {
        return Err(AnalysisError(format!("candidate {} must have a name and 2..=16 bits", c.name)));
    }
    match (c.min, c.max) {
        (Some(a), Some(b)) if a.is_finite() && b.is_finite() && a < b => Ok(()),
        (None, None) => Ok(()),
        _ => Err(AnalysisError(format!("candidate {} range must provide finite min < max", c.name))),
    }
}

fn analyze_candidate(
    graph: &Graph,
    calibration: &BTreeMap<String, TensorStats>,
    c: &Candidate,
) -> Result<CandidateReport, AnalysisError> {
    let mut estimates = Vec::new();
    let mut uncertainty = vec!["layer propagation assumes unit gain and independent additive errors; operator Jacobians are not modeled".into()];
    for t in &graph.tensors {
        let Some(stats) = calibration.get(&t.name) else { continue };
        let (lo, hi) = match (c.min, c.max) {
            (Some(lo), Some(hi)) => (lo, hi),
            _ if c.symmetric => {
                let bound = stats.min.abs().max(stats.max.abs());
                (-bound, bound)
            }
            _ => (stats.min, stats.max),
        };
        let (qmin, qmax) = if c.symmetric {
            let qmax = (1_i64 << (c.bits - 1)) - 1;
            (-qmax, qmax)
        } else {
            (0, (1_i64 << c.bits) - 1)
        };
        let step = (hi - lo) / (qmax - qmin) as f64;
        if !(step.is_finite() && step > 0.0) {
            return Err(AnalysisError(format!("candidate {} produces invalid scale for {}", c.name, t.name)));
        }
        let mse = if stats.histogram.is_empty() {
            // Uniform quantization noise; add the squared clipping error at the
            // observed interval endpoints when a candidate clips calibration.
            let clipping = ((lo - stats.min).max(0.0).powi(2)
                + (stats.max - hi).max(0.0).powi(2)) / 2.0;
            step * step / 12.0 + clipping
        } else {
            let count: u64 = stats.histogram.iter().map(|b| b.count).sum();
            if count == 0 { return Err(AnalysisError(format!("empty histogram mass for {}", t.name))); }
            stats.histogram.iter().map(|b| {
                let clamped = b.value.clamp(lo, hi);
                let code = ((clamped - lo) / step + qmin as f64).round().clamp(qmin as f64, qmax as f64);
                let reconstructed = (code - qmin as f64) * step + lo;
                b.count as f64 * (b.value - reconstructed).powi(2)
            }).sum::<f64>() / count as f64
        };
        if !mse.is_finite() {
            return Err(AnalysisError(format!("candidate {} produces non-finite error for {}", c.name, t.name)));
        }
        if stats.histogram.is_empty() {
            uncertainty.push(format!("{}: uniform-noise estimate; calibration histogram unavailable", t.name));
        }
        if c.min.is_some() && (lo > stats.min || hi < stats.max) {
            uncertainty.push(format!("{}: candidate range clips calibration bounds", t.name));
        }
        let rmse = mse.sqrt();
        let magnitude = (stats.min.abs() + stats.max.abs()) / 2.0;
        estimates.push(TensorEstimate {
            tensor: t.name.clone(), step, quant_min: qmin, quant_max: qmax,
            mse, rmse,
            relative_rmse: if magnitude > 0.0 { Some(rmse / magnitude) } else { None },
        });
    }
    estimates.sort_by(|a, b| a.tensor.cmp(&b.tensor));
    let by_name: BTreeMap<&str, f64> = estimates.iter().map(|e| (e.tensor.as_str(), e.mse)).collect();
    let mut unsupported = BTreeSet::new();
    let mut nodes = Vec::new();
    let mut accumulated = BTreeMap::<String, f64>::new();
    for n in &graph.nodes {
        let supported = matches!(n.op.as_str(), "Identity" | "Relu" | "Add" | "Sub" | "Mul" | "MatMul" | "Gemm" | "Conv" | "MaxPool" | "AveragePool" | "Reshape" | "Transpose" | "Concat" | "Flatten" | "Sigmoid" | "Tanh");
        if !supported { unsupported.insert(n.op.clone()); }
        let input_error = n.inputs.iter().map(|x| accumulated.get(x).copied().unwrap_or(0.0)).sum::<f64>();
        let local = n.outputs.iter().filter_map(|x| by_name.get(x.as_str()).copied()).sum::<f64>();
        let total = input_error + local;
        for output in &n.outputs { accumulated.insert(output.clone(), total); }
        nodes.push(NodeEstimate { node: n.name.clone(), op: n.op.clone(), local_mse: local, accumulated_mse: total });
    }
    let mut sensitivity = estimates.clone();
    sensitivity.sort_by(|a, b| b.mse.total_cmp(&a.mse).then_with(|| a.tensor.cmp(&b.tensor)));
    let total_mse = estimates.iter().map(|e| e.mse).sum();
    Ok(CandidateReport {
        candidate: c.name.clone(), tensors: estimates, sensitivity, nodes,
        total_mse, total_rmse: total_mse.sqrt(),
        unsupported_operators: unsupported.into_iter().collect(),
        uncertainty,
    })
}
