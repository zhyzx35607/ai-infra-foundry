use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

pub const SCHEMA_VERSION: u32 = 1;
/// Maximum encoded bytes for one JSONL trace. Callers should enforce this while
/// reading (before allocating an unbounded line) as well as using the parser.
pub const MAX_JSONL_LINE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_SEQUENCE_ID_BYTES: usize = 256;
pub const MAX_TASK_BYTES: usize = 128;
pub const MAX_METADATA_ENTRIES: usize = 32;
pub const MAX_METADATA_KEY_BYTES: usize = 64;
pub const MAX_METADATA_VALUE_BYTES: usize = 256;
pub const MAX_METADATA_TOTAL_BYTES: usize = 16 * 1024;
pub const MAX_TRACE_TOKENS: usize = 500_000;

fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

fn default_mask() -> bool {
    true
}

fn default_metadata() -> BTreeMap<String, String> {
    BTreeMap::new()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TraceRecord {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub sequence_id: String,
    pub task: String,
    #[serde(default = "default_metadata")]
    pub metadata: BTreeMap<String, String>,
    pub tokens: Vec<TokenRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TokenRecord {
    pub token_index: u32,
    pub probability: f64,
    pub correct: bool,
    #[serde(default = "default_mask")]
    pub mask: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Observation<'a> {
    pub sequence_id: &'a str,
    pub task: &'a str,
    pub metadata: &'a BTreeMap<String, String>,
    pub token_index: u32,
    pub probability: f64,
    pub correct: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaError(String);

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SchemaError {}

impl TraceRecord {
    /// Validate the complete bounded trace contract.
    pub fn validate(&self) -> Result<(), SchemaError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(SchemaError(format!(
                "unsupported schema_version {}; expected {}",
                self.schema_version, SCHEMA_VERSION
            )));
        }
        validate_nonempty_bounded("sequence_id", &self.sequence_id, MAX_SEQUENCE_ID_BYTES)?;
        validate_nonempty_bounded("task", &self.task, MAX_TASK_BYTES)?;
        if self.tokens.len() > MAX_TRACE_TOKENS {
            return Err(SchemaError(format!(
                "trace has {} tokens; maximum is {}",
                self.tokens.len(),
                MAX_TRACE_TOKENS
            )));
        }
        if self.metadata.len() > MAX_METADATA_ENTRIES {
            return Err(SchemaError(format!(
                "metadata has {} entries; maximum is {}",
                self.metadata.len(),
                MAX_METADATA_ENTRIES
            )));
        }
        let mut metadata_bytes = 0usize;
        for (key, value) in &self.metadata {
            validate_nonempty_bounded("metadata key", key, MAX_METADATA_KEY_BYTES)?;
            if value.len() > MAX_METADATA_VALUE_BYTES {
                return Err(SchemaError(format!(
                    "metadata value for {key:?} is {} bytes; maximum is {}",
                    value.len(),
                    MAX_METADATA_VALUE_BYTES
                )));
            }
            metadata_bytes = metadata_bytes
                .saturating_add(key.len())
                .saturating_add(value.len());
        }
        if metadata_bytes > MAX_METADATA_TOTAL_BYTES {
            return Err(SchemaError(format!(
                "metadata uses {metadata_bytes} bytes; maximum is {MAX_METADATA_TOTAL_BYTES}"
            )));
        }

        let mut previous_index = None;
        for (position, token) in self.tokens.iter().enumerate() {
            if !token.probability.is_finite() || !(0.0..=1.0).contains(&token.probability) {
                return Err(SchemaError(format!(
                    "token at position {position} has probability {}; expected a finite value in [0, 1]",
                    token.probability
                )));
            }
            if previous_index.is_some_and(|previous| token.token_index <= previous) {
                return Err(SchemaError(format!(
                    "token_index {} at position {position} is not strictly greater than the previous index",
                    token.token_index
                )));
            }
            previous_index = Some(token.token_index);
        }
        Ok(())
    }

    /// Iterate over unmasked token observations while retaining sequence and
    /// task context for slice analysis.
    pub fn observations(&self) -> impl Iterator<Item = Observation<'_>> {
        self.tokens
            .iter()
            .filter(|token| token.mask)
            .map(|token| Observation {
                sequence_id: &self.sequence_id,
                task: &self.task,
                metadata: &self.metadata,
                token_index: token.token_index,
                probability: token.probability,
                correct: token.correct,
            })
    }
}

fn validate_nonempty_bounded(
    field: &str,
    value: &str,
    maximum_bytes: usize,
) -> Result<(), SchemaError> {
    if value.trim().is_empty() {
        return Err(SchemaError(format!("{field} must not be empty")));
    }
    if value.len() > maximum_bytes {
        return Err(SchemaError(format!(
            "{field} is {} bytes; maximum is {maximum_bytes}",
            value.len()
        )));
    }
    Ok(())
}

/// Parse and validate one JSONL trace. The caller should also cap the read
/// itself with `MAX_JSONL_LINE_BYTES` so oversized records are rejected before
/// allocating their full contents.
pub fn parse_jsonl_line(line: &str) -> anyhow::Result<TraceRecord> {
    if line.len() > MAX_JSONL_LINE_BYTES {
        anyhow::bail!(
            "JSONL trace is {} bytes; maximum is {}",
            line.len(),
            MAX_JSONL_LINE_BYTES
        );
    }
    let trace: TraceRecord = serde_json::from_str(line)
        .map_err(|error| anyhow::anyhow!("invalid trace JSON: {error}"))?;
    trace.validate().map_err(anyhow::Error::msg)?;
    Ok(trace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_defaults_and_preserves_only_unmasked_observations() {
        let trace = parse_jsonl_line(
            r#"{"sequence_id":"s-1","task":"qa","tokens":[{"token_index":2,"probability":0.8,"correct":true},{"token_index":3,"probability":0.2,"correct":false,"mask":false}]}"#,
        )
        .unwrap();
        assert_eq!(trace.schema_version, 1);
        assert!(trace.metadata.is_empty());
        let observations: Vec<_> = trace.observations().collect();
        assert_eq!(observations.len(), 1);
        assert_eq!(observations[0].token_index, 2);
        assert_eq!(observations[0].sequence_id, "s-1");
    }

    #[test]
    fn rejects_bad_probability_order_and_unknown_fields() {
        let base = r#"{"sequence_id":"s","task":"t","tokens":[{"token_index":0,"probability":0.5,"correct":true},{"token_index":0,"probability":0.4,"correct":false}]}"#;
        assert!(parse_jsonl_line(base)
            .unwrap_err()
            .to_string()
            .contains("strictly greater"));
        let unknown = r#"{"sequence_id":"s","task":"t","tokens":[],"extra":true}"#;
        assert!(parse_jsonl_line(unknown).is_err());
        let invalid_probability = r#"{"sequence_id":"s","task":"t","tokens":[{"token_index":0,"probability":1.2,"correct":true}]}"#;
        assert!(parse_jsonl_line(invalid_probability)
            .unwrap_err()
            .to_string()
            .contains("finite value in [0, 1]"));
    }
}
