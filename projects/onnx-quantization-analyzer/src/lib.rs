pub mod engine;

use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub graph: engine::Graph,
    pub calibration: BTreeMap<String, engine::TensorStats>,
    pub candidates: Vec<engine::Candidate>,
}

pub fn analyze_json(input: &str) -> Result<engine::Report, String> {
    let parsed: Input = serde_json::from_str(input).map_err(|e| format!("invalid input JSON: {e}"))?;
    engine::analyze(&parsed.graph, &parsed.calibration, &parsed.candidates).map_err(|e| e.to_string())
}
