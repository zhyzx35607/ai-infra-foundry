use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Span {
    pub trace_id: String,
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub links: Vec<SpanLink>,
    /// Stable accepted-record ordinal used to construct evidence paths.
    pub index: usize,
    /// One-based JSONL line number, useful for ingestion diagnostics.
    pub line: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct SpanLink {
    pub trace_id: String,
    pub span_id: String,
    pub attributes: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub evidence_path: String,
    pub trace_id: Option<String>,
    pub span_id: Option<String>,
}
