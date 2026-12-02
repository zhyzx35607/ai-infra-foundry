//! Bounded, validated input format for compiler-produced macro expansion data.
//!
//! The input is intentionally structured: source locations must be explicit so
//! aggregation never depends on parsing compiler log text or guessing paths.

use serde::Deserialize;
use std::collections::HashSet;
use std::fmt;
use std::io::Read;

pub const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_CALL_SITES: usize = 100_000;
pub const MAX_EXPANSION_STATS: usize = 100_000;
const MAX_STRING_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputDocument {
    pub schema_version: u32,
    pub crate_name: String,
    pub call_sites: Vec<CallSite>,
    #[serde(default)]
    pub expansion_stats: Vec<ExpansionStat>,
    #[serde(default)]
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallSite {
    pub id: String,
    pub crate_name: String,
    pub macro_name: String,
    pub file: String,
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpansionStat {
    pub call_site_id: String,
    pub expanded_tokens: Option<u64>,
    pub expanded_bytes: Option<u64>,
    pub nesting_depth: Option<u32>,
    pub invocations: Option<u64>,
    pub duration_ms: Option<f64>,
}

#[derive(Debug)]
pub enum InputError {
    Oversized { limit: usize },
    Malformed(serde_json::Error),
    Invalid(String),
    Io(std::io::Error),
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Oversized { limit } => write!(f, "input exceeds {limit} byte limit"),
            Self::Malformed(error) => write!(f, "malformed JSON input: {error}"),
            Self::Invalid(message) => write!(f, "invalid input: {message}"),
            Self::Io(error) => write!(f, "could not read input: {error}"),
        }
    }
}

impl std::error::Error for InputError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Malformed(error) => Some(error),
            Self::Io(error) => Some(error),
            Self::Oversized { .. } | Self::Invalid(_) => None,
        }
    }
}

/// Parse a bounded JSON document. Oversized input is identified separately from
/// malformed JSON so the CLI can provide a useful rejection diagnostic.
pub fn parse_document(bytes: &[u8]) -> Result<InputDocument, InputError> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(InputError::Oversized {
            limit: MAX_INPUT_BYTES,
        });
    }
    let document: InputDocument = serde_json::from_slice(bytes).map_err(InputError::Malformed)?;
    validate(document)
}

/// Read at most one byte beyond the configured limit before rejecting input.
pub fn read_document<R: Read>(mut reader: R) -> Result<InputDocument, InputError> {
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(InputError::Io)?;
    parse_document(&bytes)
}

fn validate(document: InputDocument) -> Result<InputDocument, InputError> {
    if document.schema_version != 1 {
        return Err(InputError::Invalid(format!(
            "unsupported schema_version {}; expected 1",
            document.schema_version
        )));
    }
    check_text("crate_name", &document.crate_name)?;
    if document.call_sites.len() > MAX_CALL_SITES {
        return Err(InputError::Invalid(format!(
            "call_sites exceeds {MAX_CALL_SITES} entries"
        )));
    }
    if document.expansion_stats.len() > MAX_EXPANSION_STATS {
        return Err(InputError::Invalid(format!(
            "expansion_stats exceeds {MAX_EXPANSION_STATS} entries"
        )));
    }
    let mut ids = HashSet::with_capacity(document.call_sites.len());
    for site in &document.call_sites {
        check_text("call-site id", &site.id)?;
        check_text("call-site crate_name", &site.crate_name)?;
        check_text("macro_name", &site.macro_name)?;
        check_text("source file", &site.file)?;
        if site.line == 0 || site.column == 0 {
            return Err(InputError::Invalid(format!(
                "call site {} must use one-based line and column values",
                site.id
            )));
        }
        if !ids.insert(site.id.as_str()) {
            return Err(InputError::Invalid(format!(
                "duplicate call-site id {}",
                site.id
            )));
        }
    }
    for stat in &document.expansion_stats {
        check_text("expansion call_site_id", &stat.call_site_id)?;
        if !ids.contains(stat.call_site_id.as_str()) {
            return Err(InputError::Invalid(format!(
                "expansion stats refer to unknown call-site id {}",
                stat.call_site_id
            )));
        }
        if stat.invocations == Some(0) {
            return Err(InputError::Invalid(format!(
                "invocations for {} must be greater than zero when supplied",
                stat.call_site_id
            )));
        }
        if let Some(duration) = stat.duration_ms {
            if !duration.is_finite() || duration < 0.0 {
                return Err(InputError::Invalid(format!(
                    "duration_ms for {} must be finite and nonnegative",
                    stat.call_site_id
                )));
            }
        }
    }
    for diagnostic in &document.diagnostics {
        check_text("diagnostic", diagnostic)?;
    }
    Ok(document)
}

fn check_text(label: &str, text: &str) -> Result<(), InputError> {
    if text.is_empty() || text.len() > MAX_STRING_BYTES || text.trim() != text {
        return Err(InputError::Invalid(format!(
            "{label} must be nonempty, at most {MAX_STRING_BYTES} bytes, and have no surrounding whitespace"
        )));
    }
    if text.chars().any(char::is_control) {
        return Err(InputError::Invalid(format!(
            "{label} must not contain control characters"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &[u8] = br#"{
      "schema_version":1,
      "crate_name":"demo",
      "call_sites":[{"id":"c1","crate_name":"demo","macro_name":"vec","file":"src/main.rs","line":2,"column":5}],
      "expansion_stats":[{"call_site_id":"c1","expanded_tokens":12,"expanded_bytes":48,"nesting_depth":1,"invocations":3,"duration_ms":0.25}]
    }"#;

    #[test]
    fn parses_attributed_metrics_and_rejects_bad_references() {
        let parsed = parse_document(VALID).unwrap();
        assert_eq!(parsed.call_sites[0].line, 2);
        assert_eq!(parsed.expansion_stats[0].expanded_tokens, Some(12));

        let bad = br#"{"schema_version":1,"crate_name":"demo","call_sites":[],"expansion_stats":[{"call_site_id":"missing"}]}"#;
        assert!(matches!(parse_document(bad), Err(InputError::Invalid(_))));
    }

    #[test]
    fn distinguishes_oversized_and_malformed_input() {
        assert!(matches!(
            parse_document(&vec![b' '; MAX_INPUT_BYTES + 1]),
            Err(InputError::Oversized { .. })
        ));
        assert!(matches!(
            parse_document(b"{"),
            Err(InputError::Malformed(_))
        ));
    }
}
