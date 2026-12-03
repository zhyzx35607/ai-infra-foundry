pub mod policy;
pub mod stream;

use policy::{Policy, ReplacementMode};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, Write};

pub use policy::{FieldPathRule, Finding, PatternRule, ReplacementMode as RedactionMode};
pub use stream::Counters;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    RecordTooLarge,
    Malformed,
    NestingLimit,
    OutputLimit,
    Configuration(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(_) => formatter.write_str("I/O error"),
            Self::RecordTooLarge => formatter.write_str("record exceeds configured byte limit"),
            Self::Malformed => formatter.write_str("malformed JSON record"),
            Self::NestingLimit => formatter.write_str("record exceeds configured nesting limit"),
            Self::OutputLimit => formatter.write_str("record exceeds configured output limit"),
            Self::Configuration(message) => write!(formatter, "invalid configuration: {message}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<stream::Error> for Error {
    fn from(error: stream::Error) -> Self {
        match error {
            stream::Error::Io(error) => Self::Io(error),
            stream::Error::Configuration(message) => Self::Configuration(message),
            stream::Error::RecordTooLarge { .. } => Self::RecordTooLarge,
            stream::Error::Malformed { .. } => Self::Malformed,
            stream::Error::NestingLimit { .. } => Self::NestingLimit,
            stream::Error::OutputLimit { .. } => Self::OutputLimit,
        }
    }
}

/// Compatibility configuration for callers of the original `process` API.
/// New integrations can use `stream::process` with an explicit policy and
/// independent input, output, and failure limits.
#[derive(Clone, Debug)]
pub struct Config {
    pub max_record_bytes: usize,
    pub max_nesting: usize,
    pub max_output_bytes: usize,
    pub max_audit_bytes: usize,
    pub paths: Vec<String>,
    pub patterns: Vec<PatternRule>,
    pub mask: String,
    pub pseudonymize_key: Option<Vec<u8>>,
    pub pseudonym_prefix: String,
    pub pseudonym_hex_chars: usize,
    pub detect_common_fields: bool,
    pub detect_common_patterns: bool,
    pub fail_closed: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_record_bytes: 1024 * 1024,
            max_nesting: 128,
            max_output_bytes: 1024 * 1024,
            max_audit_bytes: 8 * 1024 * 1024,
            paths: Vec::new(),
            patterns: Vec::new(),
            mask: "[REDACTED]".to_owned(),
            pseudonymize_key: None,
            pseudonym_prefix: "pseudonym_".to_owned(),
            pseudonym_hex_chars: 16,
            detect_common_fields: true,
            detect_common_patterns: true,
            fail_closed: true,
        }
    }
}

/// Audit entry returned by the compatibility API. Values are intentionally
/// excluded. Streaming integrations can write the audit JSONL directly.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub record: u64,
    pub category: String,
    pub rule: String,
    pub path: String,
    pub count: u64,
}

/// Processes JSONL with bounded record, nesting, output, and compatibility
/// audit storage. For pipelines that need bounded memory across arbitrarily
/// many records, use `stream::process` and stream audit events to a writer.
pub fn process<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
) -> Result<(Counters, Vec<Diagnostic>), Error> {
    let policy = Policy {
        mode: match &config.pseudonymize_key {
            Some(key) => ReplacementMode::Pseudonymize {
                key: key.clone(),
                prefix: config.pseudonym_prefix.clone(),
                hex_chars: config.pseudonym_hex_chars,
            },
            None => ReplacementMode::Mask(config.mask.clone()),
        },
        field_paths: config
            .paths
            .iter()
            .map(|path| FieldPathRule {
                name: path.clone(),
                path: path.clone(),
            })
            .collect(),
        patterns: config.patterns.clone(),
        detect_common_fields: config.detect_common_fields,
        detect_common_patterns: config.detect_common_patterns,
    };
    let limits = stream::Limits {
        max_record_bytes: config.max_record_bytes,
        max_nesting: config.max_nesting,
        max_output_bytes: config.max_output_bytes,
        fail_closed: config.fail_closed,
    };
    let mut audit = BoundedAudit::new(config.max_audit_bytes);
    let counters = stream::process(reader, &mut writer, &mut audit, &limits, &policy)
        .map_err(Error::from)?;
    let diagnostics = audit
        .lines()
        .map(|line| {
            serde_json::from_slice::<Diagnostic>(line)
                .map_err(|_| Error::Io(io::Error::other("audit format")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((counters, diagnostics))
}

struct BoundedAudit {
    bytes: Vec<u8>,
    limit: usize,
}

impl BoundedAudit {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(limit.min(8192)),
            limit,
        }
    }
}

impl Write for BoundedAudit {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let Some(end) = self.bytes.len().checked_add(bytes.len()) else {
            return Err(io::Error::other("audit limit"));
        };
        if end > self.limit {
            return Err(io::Error::other("audit limit"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl BoundedAudit {
    fn lines(&self) -> impl Iterator<Item = &[u8]> {
        self.bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
    }
}
