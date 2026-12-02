use serde::Serialize;
use serde_json::Value;
use std::io::{BufRead, Write};

#[derive(Clone, Debug)]
pub struct Config {
    pub max_record_bytes: usize,
    pub max_nesting: usize,
    pub paths: Vec<String>,
    pub patterns: Vec<PatternRule>,
    pub mask: String,
}

#[derive(Clone, Debug)]
pub struct PatternRule {
    pub name: String,
    pub needle: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_record_bytes: 1024 * 1024,
            max_nesting: 128,
            paths: Vec::new(),
            patterns: vec![
                PatternRule {
                    name: "email".into(),
                    needle: "@".into(),
                },
                PatternRule {
                    name: "secret_token".into(),
                    needle: "sk-".into(),
                },
            ],
            mask: "[REDACTED]".into(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct Counters {
    pub records: u64,
    pub path_fields: u64,
    pub pattern_values: u64,
    pub malformed_records: u64,
    pub oversized_records: u64,
    pub nesting_limit_records: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub record: u64,
    pub category: String,
    pub rule: String,
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    RecordTooLarge,
    Malformed,
    NestingLimit,
    Configuration(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(_) => f.write_str("I/O error"),
            Self::RecordTooLarge => f.write_str("record exceeds configured byte limit"),
            Self::Malformed => f.write_str("malformed JSON record"),
            Self::NestingLimit => f.write_str("record exceeds configured nesting limit"),
            Self::Configuration(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

pub fn process<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
) -> Result<(Counters, Vec<Diagnostic>), Error> {
    validate(config)?;
    let mut counters = Counters::default();
    let mut diagnostics = Vec::new();
    let mut record = Vec::new();
    let mut record_number = 0u64;
    let mut over_limit = false;
    for byte in reader.bytes() {
        let byte = byte?;
        if byte == b'\n' {
            record_number += 1;
            finish_record(
                &record,
                over_limit,
                record_number,
                &mut writer,
                config,
                &mut counters,
                &mut diagnostics,
            )?;
            record.clear();
            over_limit = false;
        } else if !over_limit {
            if record.len() == config.max_record_bytes {
                over_limit = true;
                record.clear();
            } else {
                record.push(byte);
            }
        }
    }
    if over_limit || !record.is_empty() {
        record_number += 1;
        finish_record(
            &record,
            over_limit,
            record_number,
            &mut writer,
            config,
            &mut counters,
            &mut diagnostics,
        )?;
    }
    Ok((counters, diagnostics))
}

fn finish_record<W: Write>(
    bytes: &[u8],
    over_limit: bool,
    number: u64,
    writer: &mut W,
    config: &Config,
    counters: &mut Counters,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), Error> {
    if over_limit {
        counters.oversized_records += 1;
        return Err(Error::RecordTooLarge);
    }
    let mut value: Value = serde_json::from_slice(bytes).map_err(|_| {
        counters.malformed_records += 1;
        Error::Malformed
    })?;
    if nesting(&value) > config.max_nesting {
        counters.nesting_limit_records += 1;
        return Err(Error::NestingLimit);
    }
    counters.records += 1;
    for path in &config.paths {
        for target in path_targets_mut(&mut value, path) {
            *target = Value::String(config.mask.clone());
            counters.path_fields += 1;
            diagnostics.push(Diagnostic {
                record: number,
                category: "path".into(),
                rule: path.clone(),
            });
        }
    }
    apply_patterns(&mut value, config, number, counters, diagnostics);
    serde_json::to_writer(&mut *writer, &value)
        .map_err(|error| Error::Io(std::io::Error::other(error)))?;
    writer.write_all(b"\n")?;
    Ok(())
}

fn nesting(value: &Value) -> usize {
    match value {
        Value::Object(map) => map.values().map(|v| nesting(v) + 1).max().unwrap_or(1),
        Value::Array(items) => items.iter().map(|v| nesting(v) + 1).max().unwrap_or(1),
        _ => 0,
    }
}

fn path_targets_mut<'a>(value: &'a mut Value, path: &str) -> Vec<&'a mut Value> {
    let segments: Vec<&str> = path.split('.').filter(|s| !s.is_empty()).collect();
    fn walk<'a>(node: &'a mut Value, segments: &[&str], out: &mut Vec<&'a mut Value>) {
        if segments.is_empty() {
            out.push(node);
            return;
        }
        match node {
            Value::Object(map) => {
                if let Some(next) = map.get_mut(segments[0]) {
                    walk(next, &segments[1..], out);
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, segments, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(value, &segments, &mut out);
    out
}

fn apply_patterns(
    value: &mut Value,
    config: &Config,
    number: u64,
    counters: &mut Counters,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match value {
        Value::String(text) => {
            for rule in &config.patterns {
                if !rule.needle.is_empty() && text.contains(&rule.needle) {
                    *text = config.mask.clone();
                    counters.pattern_values += 1;
                    diagnostics.push(Diagnostic {
                        record: number,
                        category: "pattern".into(),
                        rule: rule.name.clone(),
                    });
                    break;
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                apply_patterns(item, config, number, counters, diagnostics);
            }
        }
        Value::Object(map) => {
            for child in map.values_mut() {
                apply_patterns(child, config, number, counters, diagnostics);
            }
        }
        _ => {}
    }
}

fn validate(config: &Config) -> Result<(), Error> {
    if config.max_record_bytes == 0 || config.max_nesting == 0 || config.mask.is_empty() {
        return Err(Error::Configuration(
            "limits and mask must be non-empty and positive".into(),
        ));
    }
    if config
        .paths
        .iter()
        .any(|p| p.is_empty() || p.split('.').any(str::is_empty))
    {
        return Err(Error::Configuration(
            "paths must contain non-empty dot-separated segments".into(),
        ));
    }
    if config
        .patterns
        .iter()
        .any(|rule| rule.name.is_empty() || rule.needle.is_empty())
    {
        return Err(Error::Configuration(
            "pattern names and needles must be non-empty".into(),
        ));
    }
    Ok(())
}
