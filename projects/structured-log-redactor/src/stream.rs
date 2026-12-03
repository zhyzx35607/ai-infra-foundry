use crate::policy::{Finding, Policy};
use serde::Serialize;
use serde_json::Value;
use std::io::{self, BufRead, Write};

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_record_bytes: usize,
    pub max_nesting: usize,
    pub max_output_bytes: usize,
    pub fail_closed: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_record_bytes: 1024 * 1024,
            max_nesting: 128,
            max_output_bytes: 1024 * 1024,
            fail_closed: true,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct Counters {
    pub records: u64,
    pub redactions: u64,
    pub path_fields: u64,
    pub pattern_values: u64,
    pub malformed_records: u64,
    pub oversized_records: u64,
    pub nesting_limit_records: u64,
    pub output_limit_records: u64,
    pub skipped_records: u64,
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Configuration(String),
    RecordTooLarge { record: u64 },
    Malformed { record: u64 },
    NestingLimit { record: u64 },
    OutputLimit { record: u64 },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(_) => f.write_str("I/O error"),
            Self::Configuration(message) => write!(f, "invalid configuration: {message}"),
            Self::RecordTooLarge { record } => {
                write!(f, "record {record} exceeds configured byte limit")
            }
            Self::Malformed { record } => write!(f, "record {record} is malformed JSON"),
            Self::NestingLimit { record } => {
                write!(f, "record {record} exceeds configured nesting limit")
            }
            Self::OutputLimit { record } => {
                write!(f, "record {record} exceeds configured output limit")
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

/// Processes JSONL one record at a time. Audit output is JSONL and contains only
/// rule identifiers, JSON paths, categories, counts, record numbers, and error
/// categories. A record is serialized into a bounded temporary buffer before
/// it is written to the output stream.
pub fn process<R: BufRead, W: Write, D: Write>(
    mut reader: R,
    mut output: W,
    mut audit: D,
    limits: &Limits,
    policy: &Policy,
) -> Result<Counters, Error> {
    validate_limits(limits)?;
    policy.validate().map_err(Error::Configuration)?;

    let mut counters = Counters::default();
    let mut record_number = 0u64;
    loop {
        let Some(record) = read_record(&mut reader, limits.max_record_bytes)? else {
            break;
        };
        record_number = record_number.saturating_add(1);

        if record.oversized {
            counters.oversized_records = counters.oversized_records.saturating_add(1);
            handle_record_error(
                record_number,
                "record_too_large",
                Error::RecordTooLarge {
                    record: record_number,
                },
                limits.fail_closed,
                &mut audit,
                &mut counters,
            )?;
            continue;
        }

        if exceeds_raw_nesting(&record.bytes, limits.max_nesting) {
            counters.nesting_limit_records = counters.nesting_limit_records.saturating_add(1);
            handle_record_error(
                record_number,
                "nesting_limit",
                Error::NestingLimit {
                    record: record_number,
                },
                limits.fail_closed,
                &mut audit,
                &mut counters,
            )?;
            continue;
        }

        let mut value: Value = match serde_json::from_slice(&record.bytes) {
            Ok(value) => value,
            Err(_) => {
                counters.malformed_records = counters.malformed_records.saturating_add(1);
                handle_record_error(
                    record_number,
                    "malformed_json",
                    Error::Malformed {
                        record: record_number,
                    },
                    limits.fail_closed,
                    &mut audit,
                    &mut counters,
                )?;
                continue;
            }
        };

        if exceeds_nesting(&value, limits.max_nesting) {
            counters.nesting_limit_records = counters.nesting_limit_records.saturating_add(1);
            handle_record_error(
                record_number,
                "nesting_limit",
                Error::NestingLimit {
                    record: record_number,
                },
                limits.fail_closed,
                &mut audit,
                &mut counters,
            )?;
            continue;
        }

        let findings = match policy.redact_bounded(&mut value, limits.max_output_bytes) {
            Ok(findings) => findings,
            Err(_) => {
                counters.output_limit_records = counters.output_limit_records.saturating_add(1);
                handle_record_error(
                    record_number,
                    "output_limit",
                    Error::OutputLimit {
                        record: record_number,
                    },
                    limits.fail_closed,
                    &mut audit,
                    &mut counters,
                )?;
                continue;
            }
        };
        let mut bounded = BoundedBuffer::new(limits.max_output_bytes - 1);
        let serialization = serde_json::to_writer(&mut bounded, &value);
        if bounded.exceeded || serialization.is_err() {
            counters.output_limit_records = counters.output_limit_records.saturating_add(1);
            handle_record_error(
                record_number,
                "output_limit",
                Error::OutputLimit {
                    record: record_number,
                },
                limits.fail_closed,
                &mut audit,
                &mut counters,
            )?;
            continue;
        }
        bounded.bytes.push(b'\n');
        for finding in &findings {
            counters.redactions = counters.redactions.saturating_add(finding.count);
            if finding.category == "field" || finding.category == "path" {
                counters.path_fields = counters.path_fields.saturating_add(finding.count);
            } else {
                counters.pattern_values = counters.pattern_values.saturating_add(finding.count);
            }
            write_finding(&mut audit, record_number, finding)?;
        }
        output.write_all(&bounded.bytes)?;
        counters.records = counters.records.saturating_add(1);
    }
    Ok(counters)
}

fn validate_limits(limits: &Limits) -> Result<(), Error> {
    if limits.max_record_bytes == 0
        || limits.max_nesting == 0
        || limits.max_nesting > 128
        || limits.max_output_bytes < 2
    {
        return Err(Error::Configuration(
            "record bytes and output limits must be positive and nesting must be 1 through 128"
                .into(),
        ));
    }
    Ok(())
}

fn exceeds_raw_nesting(bytes: &[u8], maximum: usize) -> bool {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    for byte in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                in_string = false;
            }
            continue;
        }

        match *byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth = depth.saturating_add(1);
                if depth > maximum {
                    return true;
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

struct Record {
    bytes: Vec<u8>,
    oversized: bool,
}

/// Reads through a single LF without ever retaining more than the configured
/// record limit. Once oversized, bytes are discarded until the next LF.
fn read_record<R: BufRead>(reader: &mut R, max_bytes: usize) -> io::Result<Option<Record>> {
    let mut bytes = Vec::with_capacity(max_bytes.min(8192));
    let mut oversized = false;
    let mut saw_byte = false;

    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if !saw_byte {
                return Ok(None);
            }
            return Ok(Some(Record { bytes, oversized }));
        }

        let newline = available.iter().position(|byte| *byte == b'\n');
        let consumed = newline.map_or(available.len(), |position| position + 1);
        let content_len = newline.unwrap_or(available.len());
        saw_byte |= consumed > 0;

        if !oversized {
            let remaining = max_bytes.saturating_sub(bytes.len());
            if content_len <= remaining {
                bytes.extend_from_slice(&available[..content_len]);
            } else {
                bytes.clear();
                oversized = true;
            }
        }
        reader.consume(consumed);

        if newline.is_some() {
            return Ok(Some(Record { bytes, oversized }));
        }
    }
}

fn exceeds_nesting(value: &Value, maximum: usize) -> bool {
    let mut stack = vec![(value, 0usize)];
    while let Some((node, parent_depth)) = stack.pop() {
        match node {
            Value::Object(object) => {
                let depth = parent_depth + 1;
                if depth > maximum {
                    return true;
                }
                stack.extend(object.values().map(|child| (child, depth)));
            }
            Value::Array(array) => {
                let depth = parent_depth + 1;
                if depth > maximum {
                    return true;
                }
                stack.extend(array.iter().map(|child| (child, depth)));
            }
            _ => {}
        }
    }
    false
}

fn handle_record_error<W: Write>(
    record: u64,
    category: &'static str,
    error: Error,
    fail_closed: bool,
    audit: &mut W,
    counters: &mut Counters,
) -> Result<(), Error> {
    write_audit_error(audit, record, category)?;
    if fail_closed {
        return Err(error);
    }
    counters.skipped_records = counters.skipped_records.saturating_add(1);
    Ok(())
}

#[derive(Serialize)]
struct AuditFinding<'a> {
    record: u64,
    category: &'a str,
    rule: &'a str,
    path: &'a str,
    count: u64,
}

fn write_finding<W: Write>(audit: &mut W, record: u64, finding: &Finding) -> Result<(), Error> {
    let entry = AuditFinding {
        record,
        category: &finding.category,
        rule: &finding.rule,
        path: &finding.path,
        count: finding.count,
    };
    serde_json::to_writer(&mut *audit, &entry).map_err(|_| Error::Io(io::Error::other("audit")))?;
    audit.write_all(b"\n")?;
    Ok(())
}

#[derive(Serialize)]
struct AuditError<'a> {
    record: u64,
    category: &'static str,
    rule: &'a str,
    path: &'static str,
    count: u8,
}

fn write_audit_error<W: Write>(
    audit: &mut W,
    record: u64,
    category: &'static str,
) -> Result<(), Error> {
    let entry = AuditError {
        record,
        category: "record_error",
        rule: category,
        path: "",
        count: 0,
    };
    serde_json::to_writer(&mut *audit, &entry).map_err(|_| Error::Io(io::Error::other("audit")))?;
    audit.write_all(b"\n")?;
    Ok(())
}

struct BoundedBuffer {
    bytes: Vec<u8>,
    limit: usize,
    exceeded: bool,
}

impl BoundedBuffer {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(limit.min(8192)),
            limit,
            exceeded: false,
        }
    }
}

impl Write for BoundedBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let Some(end) = self.bytes.len().checked_add(bytes.len()) else {
            self.exceeded = true;
            return Err(io::Error::other("output limit"));
        };
        if end > self.limit {
            self.exceeded = true;
            return Err(io::Error::other("output limit"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
