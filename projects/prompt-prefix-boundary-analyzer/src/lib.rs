use serde::{Deserialize, Serialize};
use std::io::BufRead;

pub const MAX_LINE_BYTES: usize = 1_048_576;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TokenizerIdentity {
    pub name: String,
    pub revision: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CacheParameters {
    pub model_version: String,
    pub adapter: Option<String>,
    #[serde(default)]
    pub execution_settings: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    pub label: String,
    pub token_ids: Vec<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Prompt {
    pub tokenizer: TokenizerIdentity,
    pub parameters: CacheParameters,
    pub segments: Vec<Segment>,
}

impl Prompt {
    pub fn token_ids(&self) -> Vec<u32> {
        self.segments.iter().flat_map(|s| s.token_ids.iter().copied()).collect()
    }

    fn validate(&self) -> Result<(), String> {
        if self.tokenizer.name.trim().is_empty() || self.tokenizer.revision.trim().is_empty() {
            return Err("tokenizer name and revision must not be empty".into());
        }
        if self.parameters.model_version.trim().is_empty() {
            return Err("model_version must not be empty".into());
        }
        if self.segments.iter().any(|s| s.label.trim().is_empty()) {
            return Err("segment labels must not be empty".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    pub id: String,
    pub candidate: Prompt,
    pub request: Prompt,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Diagnostic {
    TokenizerMismatch,
    AdapterMismatch,
    ModelVersionMismatch,
    ExecutionSettingsMismatch,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Analysis {
    pub id: String,
    pub reusable_token_count: usize,
    pub common_token_count: usize,
    pub candidate_token_count: usize,
    pub request_token_count: usize,
    pub compatible: bool,
    pub reusable: bool,
    pub diagnostics: Vec<Diagnostic>,
    pub partial_prefix: bool,
    pub boundary_hazard: bool,
    pub rejection: Option<String>,
}

pub fn analyze(trace: &Trace) -> Analysis {
    let candidate = trace.candidate.token_ids();
    let request = trace.request.token_ids();
    let common = candidate.iter().zip(&request).take_while(|(a, b)| a == b).count();
    let mut diagnostics = Vec::new();
    if trace.candidate.tokenizer != trace.request.tokenizer { diagnostics.push(Diagnostic::TokenizerMismatch); }
    if trace.candidate.parameters.adapter != trace.request.parameters.adapter { diagnostics.push(Diagnostic::AdapterMismatch); }
    if trace.candidate.parameters.model_version != trace.request.parameters.model_version { diagnostics.push(Diagnostic::ModelVersionMismatch); }
    if trace.candidate.parameters.execution_settings != trace.request.parameters.execution_settings { diagnostics.push(Diagnostic::ExecutionSettingsMismatch); }
    let compatible = diagnostics.is_empty();
    let candidate_complete = common == candidate.len();
    // A shared token prefix ending inside the candidate's final tokenized segment is not a
    // reusable segment boundary. Empty candidate prompts are not useful cache entries.
    let partial_prefix = common > 0 && common < candidate.len();
    let boundary_hazard = common > 0 && common < candidate.len() && trace.candidate.segments.iter().scan(0usize, |n, s| { *n += s.token_ids.len(); Some(*n) }).any(|end| end == common);
    let reusable = compatible && candidate_complete && !candidate.is_empty();
    let rejection = if reusable { None } else if !compatible { Some("parameter_or_tokenizer_mismatch".into()) } else if boundary_hazard { Some("partial_segment_boundary".into()) } else if candidate.is_empty() { Some("empty_candidate".into()) } else { Some("token_prefix_mismatch".into()) };
    Analysis { id: trace.id.clone(), reusable_token_count: if reusable { candidate.len() } else { 0 }, common_token_count: common, candidate_token_count: candidate.len(), request_token_count: request.len(), compatible, reusable, diagnostics, partial_prefix, boundary_hazard, rejection }
}

pub fn read_traces<R: BufRead>(reader: R, max_records: usize) -> Result<Vec<Trace>, String> {
    let mut traces = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| format!("line {}: {e}", index + 1))?;
        if line.len() > MAX_LINE_BYTES { return Err(format!("line {} exceeds {MAX_LINE_BYTES} bytes", index + 1)); }
        if line.trim().is_empty() { continue; }
        if traces.len() >= max_records { return Err(format!("trace count exceeds limit {max_records}")); }
        let trace: Trace = serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", index + 1))?;
        if trace.id.trim().is_empty() { return Err(format!("line {}: id must not be empty", index + 1)); }
        trace.candidate.validate().map_err(|e| format!("line {} candidate: {e}", index + 1))?;
        trace.request.validate().map_err(|e| format!("line {} request: {e}", index + 1))?;
        traces.push(trace);
    }
    Ok(traces)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn prompt(ids: &[u32], adapter: Option<&str>) -> Prompt {
        Prompt { tokenizer: TokenizerIdentity { name: "tiktoken".into(), revision: "r1".into() }, parameters: CacheParameters { model_version: "m1".into(), adapter: adapter.map(str::to_owned), execution_settings: [("dtype".into(), "bf16".into())].into() }, segments: vec![Segment { label: "system".into(), token_ids: ids.to_vec() }] }
    }
    #[test]
    fn proves_shared_prefix_boundary_hazard_and_parameter_rejection() {
        let shared = Trace { id: "shared".into(), candidate: prompt(&[1,2], None), request: prompt(&[1,2,3], None) };
        let result = analyze(&shared);
        assert!(result.reusable);
        assert_eq!(result.reusable_token_count, 2);
        let mut candidate = prompt(&[1,2], None);
        candidate.segments = vec![Segment { label: "system".into(), token_ids: vec![1] }, Segment { label: "suffix".into(), token_ids: vec![2] }];
        let boundary = Trace { id: "boundary".into(), candidate, request: prompt(&[1], None) };
        let result = analyze(&boundary);
        assert!(!result.reusable);
        assert!(result.partial_prefix);
        assert!(result.boundary_hazard);
        let mismatch = Trace { id: "parameter".into(), candidate: prompt(&[1,2], Some("a")), request: prompt(&[1,2,3], Some("b")) };
        let result = analyze(&mismatch);
        assert!(!result.reusable);
        assert_eq!(result.diagnostics, vec![Diagnostic::AdapterMismatch]);
    }
    #[test]
    fn tokenizer_and_model_mismatches_are_reported_independently() {
        let mut request = prompt(&[1,2], None);
        request.tokenizer.revision = "r2".into();
        request.parameters.model_version = "m2".into();
        let result = analyze(&Trace { id: "ids".into(), candidate: prompt(&[1,2], None), request });
        assert_eq!(result.diagnostics, vec![Diagnostic::TokenizerMismatch, Diagnostic::ModelVersionMismatch]);
    }
}
