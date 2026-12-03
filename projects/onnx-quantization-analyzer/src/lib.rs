//! Bounded, deterministic quantization error estimates for ONNX-style graph metadata.

pub mod engine;
pub mod graph;
pub mod quant;

use engine::{Graph, Report};
use serde::Deserialize;
use std::io::Read;

pub const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_CALIBRATION_BYTES: usize = 8 * 1024 * 1024;
const MAX_CANDIDATES_BYTES: usize = 1024 * 1024;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    graph: Graph,
    calibration: quant::Calibration,
    candidates: Vec<quant::QuantizationConfig>,
}

/// Analyze the combined JSON document used by stdin and the compact fixture format.
pub fn analyze_json(input: &str) -> Result<Report, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(format!("input exceeds {MAX_INPUT_BYTES} byte limit"));
    }
    let parsed: Input =
        serde_json::from_str(input).map_err(|e| format!("invalid input JSON: {e}"))?;
    let graph_bytes = serde_json::to_vec(&parsed.graph).map_err(|error| error.to_string())?;
    if graph_bytes.len() > graph::MAX_GRAPH_BYTES {
        return Err(format!(
            "graph JSON exceeds {} byte limit",
            graph::MAX_GRAPH_BYTES
        ));
    }
    engine::analyze(&parsed.graph, &parsed.calibration, &parsed.candidates)
        .map_err(|e| e.to_string())
}

/// Analyze separate bounded graph, calibration, and candidate JSON documents.
pub fn analyze_components(
    graph_json: &[u8],
    calibration_json: &[u8],
    candidates_json: &[u8],
) -> Result<Report, String> {
    let graph = graph::parse_graph(graph_json)?;
    if calibration_json.len() > MAX_CALIBRATION_BYTES {
        return Err(format!(
            "calibration JSON exceeds {MAX_CALIBRATION_BYTES} byte limit"
        ));
    }
    if candidates_json.len() > MAX_CANDIDATES_BYTES {
        return Err(format!(
            "candidate JSON exceeds {MAX_CANDIDATES_BYTES} byte limit"
        ));
    }
    let calibration: quant::Calibration = serde_json::from_slice(calibration_json)
        .map_err(|error| format!("invalid calibration JSON: {error}"))?;
    let candidates: Vec<quant::QuantizationConfig> = serde_json::from_slice(candidates_json)
        .map_err(|error| format!("invalid candidates JSON: {error}"))?;
    engine::analyze(&graph, &calibration, &candidates).map_err(|e| e.to_string())
}

/// Read one bounded document from an arbitrary reader.
pub fn read_bounded<R: Read>(
    mut reader: R,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::with_capacity(max_bytes.min(8192));
    let mut limited = reader.by_ref().take((max_bytes as u64).saturating_add(1));
    limited
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read {label}: {error}"))?;
    if bytes.len() > max_bytes {
        return Err(format!("{label} exceeds {max_bytes} byte limit"));
    }
    Ok(bytes)
}
