//! Bounded streaming analysis for allocation/free JSONL traces.

#![forbid(unsafe_code)]

pub mod generator;

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap},
    fmt,
    io::{self, BufRead, Cursor},
};

const HARD_MAX_EVENTS: u64 = 10_000_000;
const HARD_MAX_LIVE_ALLOCATIONS: usize = 1_000_000;
const HARD_MAX_GROUPS: usize = 4_096;
const HARD_MAX_LINE_BYTES: usize = 1_048_576;
const HARD_MAX_SAMPLES: usize = 256;
const MAX_ID_BYTES: usize = 256;
const MAX_TAG_BYTES: usize = 128;
const LIFETIME_BUCKETS: usize = 64;

/// User-configurable limits. Values above the hard safety caps are clamped.
#[derive(Clone, Debug)]
pub struct AnalyzerConfig {
    pub max_events: u64,
    pub max_live_allocations: usize,
    pub max_groups: usize,
    pub max_line_bytes: usize,
    pub max_samples: usize,
    pub short_lifetime_ns: u64,
    pub suspected_leak_age_ns: u64,
}

impl Default for AnalyzerConfig {
    fn default() -> Self {
        Self {
            max_events: 2_000_000,
            max_live_allocations: 250_000,
            max_groups: 128,
            max_line_bytes: 64 * 1024,
            max_samples: 32,
            short_lifetime_ns: 10_000_000,
            suspected_leak_age_ns: 1_000_000_000,
        }
    }
}

#[derive(Clone, Debug)]
pub struct EffectiveLimits {
    pub max_events: u64,
    pub max_live_allocations: usize,
    pub max_groups_per_dimension: usize,
    pub max_line_bytes: usize,
    pub max_samples: usize,
    pub short_lifetime_ns: u64,
    pub suspected_leak_age_ns: u64,
    pub configuration_clamped: bool,
}

impl AnalyzerConfig {
    fn effective(&self) -> EffectiveLimits {
        let max_events = self.max_events.min(HARD_MAX_EVENTS);
        let max_live_allocations = self.max_live_allocations.min(HARD_MAX_LIVE_ALLOCATIONS);
        let max_groups_per_dimension = self.max_groups.min(HARD_MAX_GROUPS);
        let max_line_bytes = self.max_line_bytes.clamp(1, HARD_MAX_LINE_BYTES);
        let max_samples = self.max_samples.min(HARD_MAX_SAMPLES);
        EffectiveLimits {
            max_events,
            max_live_allocations,
            max_groups_per_dimension,
            max_line_bytes,
            max_samples,
            short_lifetime_ns: self.short_lifetime_ns,
            suspected_leak_age_ns: self.suspected_leak_age_ns,
            configuration_clamped: max_events != self.max_events
                || max_live_allocations != self.max_live_allocations
                || max_groups_per_dimension != self.max_groups
                || max_line_bytes != self.max_line_bytes
                || max_samples != self.max_samples,
        }
    }
}

#[derive(Debug)]
pub struct AnalyzeError(io::Error);

impl fmt::Display for AnalyzeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "failed to read allocation trace: {}", self.0)
    }
}

impl std::error::Error for AnalyzeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// Counters and aggregates are exact for tracked events. Bytes use `u128` so a
/// bounded number of valid `u64` allocation sizes cannot overflow the report.
#[derive(Clone, Debug)]
pub struct Aggregate {
    pub allocation_count: u64,
    pub matched_free_count: u64,
    pub allocated_bytes: u128,
    pub freed_bytes: u128,
    pub current_live_allocations: u64,
    pub current_live_bytes: u128,
    pub peak_live_bytes: u128,
    pub completed_lifetimes: u64,
    pub truncated_lifetimes: u64,
    pub short_lived_count: u64,
    pub short_lived_bytes: u128,
    pub lifetime_ns_total: u128,
    pub lifetime_ns_max: u64,
    /// Log2 lifetime buckets: bucket 0 is 0–1ns; bucket k (1–63) covers
    /// `[2^k, 2^(k+1)-1]`, with bucket 63 including all larger `u64` values.
    pub lifetime_histogram: Vec<u64>,
    pub suspected_leak_count: u64,
    pub suspected_leak_bytes: u128,
}

impl Aggregate {
    fn new() -> Self {
        Self {
            allocation_count: 0,
            matched_free_count: 0,
            allocated_bytes: 0,
            freed_bytes: 0,
            current_live_allocations: 0,
            current_live_bytes: 0,
            peak_live_bytes: 0,
            completed_lifetimes: 0,
            truncated_lifetimes: 0,
            short_lived_count: 0,
            short_lived_bytes: 0,
            lifetime_ns_total: 0,
            lifetime_ns_max: 0,
            lifetime_histogram: vec![0; LIFETIME_BUCKETS],
            suspected_leak_count: 0,
            suspected_leak_bytes: 0,
        }
    }

    fn allocation(&mut self, size: u64) {
        let size = u128::from(size);
        self.allocation_count += 1;
        self.allocated_bytes += size;
        self.current_live_allocations += 1;
        self.current_live_bytes += size;
        self.peak_live_bytes = self.peak_live_bytes.max(self.current_live_bytes);
    }

    fn free(&mut self, size: u64, lifetime_ns: u64, short_lifetime_ns: u64) {
        let size = u128::from(size);
        self.matched_free_count += 1;
        self.freed_bytes += size;
        self.current_live_allocations -= 1;
        self.current_live_bytes -= size;
        self.completed_lifetimes += 1;
        self.lifetime_ns_total += u128::from(lifetime_ns);
        self.lifetime_ns_max = self.lifetime_ns_max.max(lifetime_ns);
        self.lifetime_histogram[lifetime_bucket(lifetime_ns)] += 1;
        if lifetime_ns <= short_lifetime_ns {
            self.short_lived_count += 1;
            self.short_lived_bytes += size;
        }
    }

    fn open_at_end(&mut self, age_ns: u64, leak_age_ns: u64, size: u64) {
        self.truncated_lifetimes += 1;
        if age_ns >= leak_age_ns {
            self.suspected_leak_count += 1;
            self.suspected_leak_bytes += u128::from(size);
        }
    }
}

#[derive(Clone, Debug)]
pub struct Attribution {
    pub key: String,
    pub overflow_bucket: bool,
    pub metrics: Aggregate,
}

#[derive(Clone, Debug)]
pub struct InputSummary {
    /// Non-empty JSONL records consumed and considered (excluding a record
    /// used only to detect that the event limit was exceeded).
    pub records_processed: u64,
    pub decoded_events: u64,
    pub allocation_events: u64,
    pub free_events: u64,
    pub input_exhausted: bool,
    pub event_limit_reached: bool,
}

#[derive(Clone, Debug)]
pub struct DiagnosticSample {
    pub record: u64,
    pub code: &'static str,
}

#[derive(Clone, Debug, Default)]
pub struct Diagnostics {
    pub invalid_records: u64,
    pub overlong_records: u64,
    pub duplicate_allocations: u64,
    pub unmatched_frees: u64,
    pub allocations_ignored_state_limit: u64,
    pub sequence_gap_events: u64,
    pub missing_sequence_numbers: u64,
    pub duplicate_sequences: u64,
    pub out_of_order_sequences: u64,
    pub timestamp_regressions: u64,
    pub tag_attribution_overflows: u64,
    pub size_class_attribution_overflows: u64,
    pub samples: Vec<DiagnosticSample>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveAllocation {
    pub id: String,
    pub tag: String,
    pub size: u64,
    pub size_class: String,
    pub allocation_sequence: u64,
    pub allocation_time_ns: u64,
    pub age_ns: u64,
    pub suspected_leak: bool,
}

#[derive(Clone, Debug)]
pub struct ChurnFinding {
    pub dimension: &'static str,
    pub key: String,
    pub overflow_bucket: bool,
    pub short_lived_count: u64,
    pub short_lived_bytes: u128,
    pub allocated_bytes: u128,
    pub completed_lifetimes: u64,
}

#[derive(Clone, Debug)]
pub struct RetentionFindings {
    pub live_allocations_at_end: u64,
    pub live_bytes_at_end: u128,
    pub suspected_leak_allocations: u64,
    pub suspected_leak_bytes: u128,
    pub representatives_truncated: bool,
    pub representative_long_lived: Vec<LiveAllocation>,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub report_version: u32,
    pub limits: EffectiveLimits,
    pub input: InputSummary,
    pub totals: Aggregate,
    pub diagnostics: Diagnostics,
    pub per_tag: Vec<Attribution>,
    pub per_size_class: Vec<Attribution>,
    pub churn_findings: Vec<ChurnFinding>,
    pub retention: RetentionFindings,
    pub uncertainty_markers: Vec<String>,
    /// False when malformed/missing events or sequence anomalies can change
    /// reconstructed global live-memory accounting.
    pub global_accounting_exact: bool,
    /// False when event times regress or missing/invalid events could affect
    /// reconstructed allocation durations.
    pub lifetime_timing_exact: bool,
    /// False when a cardinality cap merged some labels into an `other` bucket.
    pub attribution_complete: bool,
}

impl Report {
    /// Render a deterministic, human-readable JSON report.
    pub fn to_json_pretty(&self) -> String {
        let mut output = String::new();
        write_json(&report_json(self), &mut output, true, 0);
        output
    }

    /// Render the same report on one line for machine pipelines.
    pub fn to_json_compact(&self) -> String {
        let mut output = String::new();
        write_json(&report_json(self), &mut output, false, 0);
        output
    }
}

#[derive(Clone, Debug)]
enum JsonValue {
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

fn report_json(report: &Report) -> JsonValue {
    object(vec![
        ("report_version", number(report.report_version)),
        ("limits", limits_json(&report.limits)),
        ("input", input_json(&report.input)),
        ("totals", aggregate_json(&report.totals)),
        ("diagnostics", diagnostics_json(&report.diagnostics)),
        (
            "per_tag",
            JsonValue::Array(report.per_tag.iter().map(attribution_json).collect()),
        ),
        (
            "per_size_class",
            JsonValue::Array(report.per_size_class.iter().map(attribution_json).collect()),
        ),
        (
            "churn_findings",
            JsonValue::Array(report.churn_findings.iter().map(churn_json).collect()),
        ),
        ("retention", retention_json(&report.retention)),
        (
            "uncertainty_markers",
            JsonValue::Array(
                report
                    .uncertainty_markers
                    .iter()
                    .cloned()
                    .map(JsonValue::String)
                    .collect(),
            ),
        ),
        (
            "global_accounting_exact",
            JsonValue::Bool(report.global_accounting_exact),
        ),
        (
            "lifetime_timing_exact",
            JsonValue::Bool(report.lifetime_timing_exact),
        ),
        (
            "attribution_complete",
            JsonValue::Bool(report.attribution_complete),
        ),
    ])
}

fn limits_json(limits: &EffectiveLimits) -> JsonValue {
    object(vec![
        ("max_events", number(limits.max_events)),
        ("max_live_allocations", number(limits.max_live_allocations)),
        (
            "max_groups_per_dimension",
            number(limits.max_groups_per_dimension),
        ),
        ("max_line_bytes", number(limits.max_line_bytes)),
        ("max_samples", number(limits.max_samples)),
        ("short_lifetime_ns", number(limits.short_lifetime_ns)),
        (
            "suspected_leak_age_ns",
            number(limits.suspected_leak_age_ns),
        ),
        (
            "configuration_clamped",
            JsonValue::Bool(limits.configuration_clamped),
        ),
    ])
}

fn input_json(input: &InputSummary) -> JsonValue {
    object(vec![
        ("records_processed", number(input.records_processed)),
        ("decoded_events", number(input.decoded_events)),
        ("allocation_events", number(input.allocation_events)),
        ("free_events", number(input.free_events)),
        ("input_exhausted", JsonValue::Bool(input.input_exhausted)),
        (
            "event_limit_reached",
            JsonValue::Bool(input.event_limit_reached),
        ),
    ])
}

fn aggregate_json(metrics: &Aggregate) -> JsonValue {
    object(vec![
        ("allocation_count", number(metrics.allocation_count)),
        ("matched_free_count", number(metrics.matched_free_count)),
        ("allocated_bytes", number(metrics.allocated_bytes)),
        ("freed_bytes", number(metrics.freed_bytes)),
        (
            "current_live_allocations",
            number(metrics.current_live_allocations),
        ),
        ("current_live_bytes", number(metrics.current_live_bytes)),
        ("peak_live_bytes", number(metrics.peak_live_bytes)),
        ("completed_lifetimes", number(metrics.completed_lifetimes)),
        ("truncated_lifetimes", number(metrics.truncated_lifetimes)),
        ("short_lived_count", number(metrics.short_lived_count)),
        ("short_lived_bytes", number(metrics.short_lived_bytes)),
        ("lifetime_ns_total", number(metrics.lifetime_ns_total)),
        ("lifetime_ns_max", number(metrics.lifetime_ns_max)),
        (
            "lifetime_histogram",
            JsonValue::Array(
                metrics
                    .lifetime_histogram
                    .iter()
                    .copied()
                    .map(number)
                    .collect(),
            ),
        ),
        ("suspected_leak_count", number(metrics.suspected_leak_count)),
        ("suspected_leak_bytes", number(metrics.suspected_leak_bytes)),
    ])
}

fn diagnostics_json(diagnostics: &Diagnostics) -> JsonValue {
    object(vec![
        ("invalid_records", number(diagnostics.invalid_records)),
        ("overlong_records", number(diagnostics.overlong_records)),
        (
            "duplicate_allocations",
            number(diagnostics.duplicate_allocations),
        ),
        ("unmatched_frees", number(diagnostics.unmatched_frees)),
        (
            "allocations_ignored_state_limit",
            number(diagnostics.allocations_ignored_state_limit),
        ),
        (
            "sequence_gap_events",
            number(diagnostics.sequence_gap_events),
        ),
        (
            "missing_sequence_numbers",
            number(diagnostics.missing_sequence_numbers),
        ),
        (
            "duplicate_sequences",
            number(diagnostics.duplicate_sequences),
        ),
        (
            "out_of_order_sequences",
            number(diagnostics.out_of_order_sequences),
        ),
        (
            "timestamp_regressions",
            number(diagnostics.timestamp_regressions),
        ),
        (
            "tag_attribution_overflows",
            number(diagnostics.tag_attribution_overflows),
        ),
        (
            "size_class_attribution_overflows",
            number(diagnostics.size_class_attribution_overflows),
        ),
        (
            "samples",
            JsonValue::Array(
                diagnostics
                    .samples
                    .iter()
                    .map(|sample| {
                        object(vec![
                            ("record", number(sample.record)),
                            ("code", JsonValue::String(sample.code.to_owned())),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

fn attribution_json(attribution: &Attribution) -> JsonValue {
    object(vec![
        ("key", JsonValue::String(attribution.key.clone())),
        (
            "overflow_bucket",
            JsonValue::Bool(attribution.overflow_bucket),
        ),
        ("metrics", aggregate_json(&attribution.metrics)),
    ])
}

fn churn_json(finding: &ChurnFinding) -> JsonValue {
    object(vec![
        ("dimension", JsonValue::String(finding.dimension.to_owned())),
        ("key", JsonValue::String(finding.key.clone())),
        ("overflow_bucket", JsonValue::Bool(finding.overflow_bucket)),
        ("short_lived_count", number(finding.short_lived_count)),
        ("short_lived_bytes", number(finding.short_lived_bytes)),
        ("allocated_bytes", number(finding.allocated_bytes)),
        ("completed_lifetimes", number(finding.completed_lifetimes)),
    ])
}

fn retention_json(retention: &RetentionFindings) -> JsonValue {
    object(vec![
        (
            "live_allocations_at_end",
            number(retention.live_allocations_at_end),
        ),
        ("live_bytes_at_end", number(retention.live_bytes_at_end)),
        (
            "suspected_leak_allocations",
            number(retention.suspected_leak_allocations),
        ),
        (
            "suspected_leak_bytes",
            number(retention.suspected_leak_bytes),
        ),
        (
            "representatives_truncated",
            JsonValue::Bool(retention.representatives_truncated),
        ),
        (
            "representative_long_lived",
            JsonValue::Array(
                retention
                    .representative_long_lived
                    .iter()
                    .map(live_allocation_json)
                    .collect(),
            ),
        ),
    ])
}

fn live_allocation_json(allocation: &LiveAllocation) -> JsonValue {
    object(vec![
        ("id", JsonValue::String(allocation.id.clone())),
        ("tag", JsonValue::String(allocation.tag.clone())),
        ("size", number(allocation.size)),
        (
            "size_class",
            JsonValue::String(allocation.size_class.clone()),
        ),
        (
            "allocation_sequence",
            number(allocation.allocation_sequence),
        ),
        ("allocation_time_ns", number(allocation.allocation_time_ns)),
        ("age_ns", number(allocation.age_ns)),
        ("suspected_leak", JsonValue::Bool(allocation.suspected_leak)),
    ])
}

fn object(fields: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn number(value: impl ToString) -> JsonValue {
    JsonValue::Number(value.to_string())
}

fn write_json(value: &JsonValue, output: &mut String, pretty: bool, depth: usize) {
    match value {
        JsonValue::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
        JsonValue::Number(value) => output.push_str(value),
        JsonValue::String(value) => write_json_string(value, output),
        JsonValue::Array(values) => {
            output.push('[');
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                if pretty {
                    output.push('\n');
                    indent(output, depth + 1);
                }
                write_json(value, output, pretty, depth + 1);
            }
            if pretty && !values.is_empty() {
                output.push('\n');
                indent(output, depth);
            }
            output.push(']');
        }
        JsonValue::Object(fields) => {
            output.push('{');
            for (index, (key, value)) in fields.iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                if pretty {
                    output.push('\n');
                    indent(output, depth + 1);
                }
                write_json_string(key, output);
                output.push(':');
                if pretty {
                    output.push(' ');
                }
                write_json(value, output, pretty, depth + 1);
            }
            if pretty && !fields.is_empty() {
                output.push('\n');
                indent(output, depth);
            }
            output.push('}');
        }
    }
}

fn indent(output: &mut String, depth: usize) {
    for _ in 0..depth {
        output.push_str("  ");
    }
}

fn write_json_string(value: &str, output: &mut String) {
    output.push('"');
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\u{08}' => output.push_str("\\b"),
            '\u{0c}' => output.push_str("\\f"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character <= '\u{1f}' => {
                output.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => output.push(character),
        }
    }
    output.push('"');
}

struct Event {
    seq: u64,
    time_ns: u64,
    op: String,
    id: String,
    size: Option<u64>,
    tag: Option<String>,
}

struct ParseFailure {
    code: &'static str,
}

struct JsonParser<'a> {
    input: &'a [u8],
    position: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self { input, position: 0 }
    }

    fn parse_event(mut self) -> Result<Event, ParseFailure> {
        self.whitespace();
        self.byte(b'{')?;
        self.whitespace();
        let mut seq = None;
        let mut time_ns = None;
        let mut op = None;
        let mut id = None;
        let mut size = None;
        let mut tag = None;
        if !self.take(b'}') {
            loop {
                self.whitespace();
                let key = self.string()?;
                self.whitespace();
                self.byte(b':')?;
                self.whitespace();
                match key.as_str() {
                    "seq" => set_once(&mut seq, self.unsigned()?)?,
                    "time_ns" => set_once(&mut time_ns, self.unsigned()?)?,
                    "op" => set_once(&mut op, self.string_value()?)?,
                    "id" => set_once(&mut id, self.string_value()?)?,
                    "size" => set_once(&mut size, self.unsigned()?)?,
                    "tag" => set_once(&mut tag, self.string_value()?)?,
                    _ => self.skip_value(0)?,
                }
                self.whitespace();
                if self.take(b'}') {
                    break;
                }
                self.byte(b',')?;
            }
        }
        self.whitespace();
        if self.position != self.input.len() {
            return Err(ParseFailure {
                code: "invalid_json",
            });
        }
        Ok(Event {
            seq: seq.ok_or(ParseFailure {
                code: "invalid_event",
            })?,
            time_ns: time_ns.ok_or(ParseFailure {
                code: "invalid_event",
            })?,
            op: op.ok_or(ParseFailure {
                code: "invalid_event",
            })?,
            id: id.ok_or(ParseFailure {
                code: "invalid_event",
            })?,
            size,
            tag,
        })
    }

    fn whitespace(&mut self) {
        while self
            .input
            .get(self.position)
            .is_some_and(|byte| matches!(byte, b' ' | b'\n' | b'\r' | b'\t'))
        {
            self.position += 1;
        }
    }

    fn take(&mut self, expected: u8) -> bool {
        if self.input.get(self.position) == Some(&expected) {
            self.position += 1;
            true
        } else {
            false
        }
    }

    fn byte(&mut self, expected: u8) -> Result<(), ParseFailure> {
        if self.take(expected) {
            Ok(())
        } else {
            Err(ParseFailure {
                code: "invalid_json",
            })
        }
    }

    fn string_value(&mut self) -> Result<String, ParseFailure> {
        if self.input.get(self.position) != Some(&b'"') {
            return Err(ParseFailure {
                code: "invalid_event",
            });
        }
        self.string()
    }

    fn string(&mut self) -> Result<String, ParseFailure> {
        self.byte(b'"')?;
        let mut output = Vec::new();
        loop {
            let byte = *self.input.get(self.position).ok_or(ParseFailure {
                code: "invalid_json",
            })?;
            self.position += 1;
            match byte {
                b'"' => {
                    return String::from_utf8(output).map_err(|_| ParseFailure {
                        code: "invalid_json",
                    });
                }
                b'\\' => {
                    let escaped = *self.input.get(self.position).ok_or(ParseFailure {
                        code: "invalid_json",
                    })?;
                    self.position += 1;
                    match escaped {
                        b'"' | b'\\' | b'/' => output.push(escaped),
                        b'b' => output.push(8),
                        b'f' => output.push(12),
                        b'n' => output.push(b'\n'),
                        b'r' => output.push(b'\r'),
                        b't' => output.push(b'\t'),
                        b'u' => {
                            let first = self.hex_quad()?;
                            let scalar = if (0xd800..=0xdbff).contains(&first) {
                                if !self.take(b'\\') || !self.take(b'u') {
                                    return Err(ParseFailure {
                                        code: "invalid_json",
                                    });
                                }
                                let second = self.hex_quad()?;
                                if !(0xdc00..=0xdfff).contains(&second) {
                                    return Err(ParseFailure {
                                        code: "invalid_json",
                                    });
                                }
                                0x10000
                                    + (((first - 0xd800) as u32) << 10)
                                    + (second - 0xdc00) as u32
                            } else if (0xdc00..=0xdfff).contains(&first) {
                                return Err(ParseFailure {
                                    code: "invalid_json",
                                });
                            } else {
                                first as u32
                            };
                            let character = char::from_u32(scalar).ok_or(ParseFailure {
                                code: "invalid_json",
                            })?;
                            let mut encoded = [0; 4];
                            output
                                .extend_from_slice(character.encode_utf8(&mut encoded).as_bytes());
                        }
                        _ => {
                            return Err(ParseFailure {
                                code: "invalid_json",
                            })
                        }
                    }
                }
                0..=0x1f => {
                    return Err(ParseFailure {
                        code: "invalid_json",
                    })
                }
                _ => output.push(byte),
            }
        }
    }

    fn hex_quad(&mut self) -> Result<u16, ParseFailure> {
        let mut value = 0u16;
        for _ in 0..4 {
            let digit = *self.input.get(self.position).ok_or(ParseFailure {
                code: "invalid_json",
            })?;
            self.position += 1;
            value = value
                .checked_mul(16)
                .and_then(|current| current.checked_add(hex_value(digit)?))
                .ok_or(ParseFailure {
                    code: "invalid_json",
                })?;
        }
        Ok(value)
    }

    fn unsigned(&mut self) -> Result<u64, ParseFailure> {
        let start = self.position;
        self.number()?;
        let token =
            std::str::from_utf8(&self.input[start..self.position]).map_err(|_| ParseFailure {
                code: "invalid_json",
            })?;
        token.parse::<u64>().map_err(|_| ParseFailure {
            code: "invalid_event",
        })
    }

    fn number(&mut self) -> Result<(), ParseFailure> {
        let start = self.position;
        self.take(b'-');
        if self.take(b'0') {
            if self
                .input
                .get(self.position)
                .is_some_and(u8::is_ascii_digit)
            {
                return Err(ParseFailure {
                    code: "invalid_json",
                });
            }
        } else {
            self.digits(true)?;
        }
        if self.take(b'.') {
            self.digits(true)?;
        }
        if self.take(b'e') || self.take(b'E') {
            if !self.take(b'+') {
                self.take(b'-');
            }
            self.digits(true)?;
        }
        if self.position == start {
            return Err(ParseFailure {
                code: "invalid_json",
            });
        }
        Ok(())
    }

    fn digits(&mut self, required: bool) -> Result<(), ParseFailure> {
        let start = self.position;
        while self
            .input
            .get(self.position)
            .is_some_and(u8::is_ascii_digit)
        {
            self.position += 1;
        }
        if required && start == self.position {
            Err(ParseFailure {
                code: "invalid_json",
            })
        } else {
            Ok(())
        }
    }

    fn skip_value(&mut self, depth: usize) -> Result<(), ParseFailure> {
        if depth >= 32 {
            return Err(ParseFailure {
                code: "json_depth_limit",
            });
        }
        self.whitespace();
        match self.input.get(self.position).copied() {
            Some(b'"') => self.string().map(|_| ()),
            Some(b'{') => {
                self.position += 1;
                self.whitespace();
                if self.take(b'}') {
                    return Ok(());
                }
                loop {
                    self.whitespace();
                    self.string()?;
                    self.whitespace();
                    self.byte(b':')?;
                    self.skip_value(depth + 1)?;
                    self.whitespace();
                    if self.take(b'}') {
                        return Ok(());
                    }
                    self.byte(b',')?;
                }
            }
            Some(b'[') => {
                self.position += 1;
                self.whitespace();
                if self.take(b']') {
                    return Ok(());
                }
                loop {
                    self.skip_value(depth + 1)?;
                    self.whitespace();
                    if self.take(b']') {
                        return Ok(());
                    }
                    self.byte(b',')?;
                }
            }
            Some(b't') => self.literal(b"true"),
            Some(b'f') => self.literal(b"false"),
            Some(b'n') => self.literal(b"null"),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(ParseFailure {
                code: "invalid_json",
            }),
        }
    }

    fn literal(&mut self, expected: &[u8]) -> Result<(), ParseFailure> {
        let end = self.position.saturating_add(expected.len());
        if self.input.get(self.position..end) == Some(expected) {
            self.position = end;
            Ok(())
        } else {
            Err(ParseFailure {
                code: "invalid_json",
            })
        }
    }
}

fn set_once<T>(target: &mut Option<T>, value: T) -> Result<(), ParseFailure> {
    if target.is_some() {
        return Err(ParseFailure {
            code: "duplicate_json_field",
        });
    }
    *target = Some(value);
    Ok(())
}

fn hex_value(byte: u8) -> Option<u16> {
    match byte {
        b'0'..=b'9' => Some(u16::from(byte - b'0')),
        b'a'..=b'f' => Some(u16::from(byte - b'a') + 10),
        b'A'..=b'F' => Some(u16::from(byte - b'A') + 10),
        _ => None,
    }
}

fn parse_event(input: &[u8]) -> Result<Event, ParseFailure> {
    JsonParser::new(input).parse_event()
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum AttributionKey {
    Named(String),
    Other,
}

impl AttributionKey {
    fn display(&self) -> (&str, bool) {
        match self {
            Self::Named(name) => (name, false),
            Self::Other => ("other", true),
        }
    }
}

struct GroupTable {
    values: BTreeMap<AttributionKey, Aggregate>,
    named_count: usize,
    max_named: usize,
}

impl GroupTable {
    fn new(max_named: usize) -> Self {
        Self {
            values: BTreeMap::new(),
            named_count: 0,
            max_named,
        }
    }

    fn route(&mut self, name: &str) -> (AttributionKey, bool) {
        let key = AttributionKey::Named(name.to_owned());
        if self.values.contains_key(&key) {
            return (key, false);
        }
        if self.named_count < self.max_named {
            self.named_count += 1;
            self.values.insert(key.clone(), Aggregate::new());
            (key, false)
        } else {
            self.values
                .entry(AttributionKey::Other)
                .or_insert_with(Aggregate::new);
            (AttributionKey::Other, true)
        }
    }

    fn get_mut(&mut self, key: &AttributionKey) -> &mut Aggregate {
        self.values
            .get_mut(key)
            .expect("every routed attribution has an aggregate")
    }

    fn report(&self) -> Vec<Attribution> {
        self.values
            .iter()
            .map(|(key, metrics)| {
                let (key, overflow_bucket) = key.display();
                Attribution {
                    key: key.to_owned(),
                    overflow_bucket,
                    metrics: metrics.clone(),
                }
            })
            .collect()
    }
}

#[derive(Clone)]
struct OpenAllocation {
    size: u64,
    tag: String,
    size_class: String,
    tag_key: AttributionKey,
    size_class_key: AttributionKey,
    sequence: u64,
    time_ns: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RankedAllocation(LiveAllocation);

impl Ord for RankedAllocation {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0
            .age_ns
            .cmp(&other.0.age_ns)
            .then_with(|| self.0.size.cmp(&other.0.size))
            .then_with(|| other.0.id.cmp(&self.0.id))
    }
}

impl PartialOrd for RankedAllocation {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

enum BoundedLine {
    Eof,
    Line { too_long: bool },
}

/// Analyze a buffered reader without retaining its input. The event table,
/// label cardinality, line buffer, and diagnostic samples all have hard caps.
pub fn analyze_reader<R: BufRead>(
    mut reader: R,
    config: AnalyzerConfig,
) -> Result<Report, AnalyzeError> {
    let limits = config.effective();
    let mut line = Vec::with_capacity(limits.max_line_bytes.min(8 * 1024));
    let mut totals = Aggregate::new();
    let mut tags = GroupTable::new(limits.max_groups_per_dimension);
    let mut size_classes = GroupTable::new(limits.max_groups_per_dimension);
    let mut open = HashMap::<String, OpenAllocation>::new();
    let mut diagnostics = Diagnostics::default();
    let mut markers = BTreeSet::<String>::new();
    let mut records_processed = 0u64;
    let mut decoded_events = 0u64;
    let mut allocation_events = 0u64;
    let mut free_events = 0u64;
    let mut last_sequence = None::<u64>;
    let mut last_time_ns = None::<u64>;
    let mut input_exhausted = false;
    let mut event_limit_reached = false;
    let mut record_number = 0u64;

    loop {
        let line_status = read_bounded_line(&mut reader, limits.max_line_bytes, &mut line)
            .map_err(AnalyzeError)?;
        let too_long = match line_status {
            BoundedLine::Eof => {
                input_exhausted = true;
                break;
            }
            BoundedLine::Line { too_long } => too_long,
        };
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line
            .iter()
            .all(|byte| matches!(*byte, b' ' | b'\t' | b'\r' | b'\n'))
        {
            continue;
        }
        if records_processed == limits.max_events {
            event_limit_reached = true;
            markers.insert("event_limit_reached".to_owned());
            sample(
                &mut diagnostics,
                limits.max_samples,
                record_number + 1,
                "event_limit_reached",
            );
            break;
        }
        records_processed += 1;
        record_number += 1;
        if too_long {
            diagnostics.overlong_records += 1;
            diagnostics.invalid_records += 1;
            markers.insert("overlong_records".to_owned());
            sample(
                &mut diagnostics,
                limits.max_samples,
                record_number,
                "overlong_record",
            );
            continue;
        }

        let event = match parse_event(&line) {
            Ok(event) => event,
            Err(error) => {
                diagnostics.invalid_records += 1;
                markers.insert("invalid_records".to_owned());
                sample(
                    &mut diagnostics,
                    limits.max_samples,
                    record_number,
                    error.code,
                );
                continue;
            }
        };
        decoded_events += 1;
        match event.op.as_str() {
            "alloc" => allocation_events += 1,
            "free" => free_events += 1,
            _ => {}
        }
        match last_sequence {
            None if event.seq > 0 => {
                diagnostics.sequence_gap_events += 1;
                diagnostics.missing_sequence_numbers += event.seq;
                markers.insert("sequence_gaps".to_owned());
                markers.insert("leading_sequence_gap".to_owned());
                sample(
                    &mut diagnostics,
                    limits.max_samples,
                    record_number,
                    "leading_sequence_gap",
                );
            }
            Some(previous) if event.seq == previous => {
                diagnostics.duplicate_sequences += 1;
                markers.insert("duplicate_sequences".to_owned());
                sample(
                    &mut diagnostics,
                    limits.max_samples,
                    record_number,
                    "duplicate_sequence",
                );
            }
            Some(previous) if event.seq < previous => {
                diagnostics.out_of_order_sequences += 1;
                markers.insert("out_of_order_sequences".to_owned());
                sample(
                    &mut diagnostics,
                    limits.max_samples,
                    record_number,
                    "out_of_order_sequence",
                );
            }
            Some(previous) if event.seq - previous > 1 => {
                diagnostics.sequence_gap_events += 1;
                diagnostics.missing_sequence_numbers += event.seq - previous - 1;
                markers.insert("sequence_gaps".to_owned());
                sample(
                    &mut diagnostics,
                    limits.max_samples,
                    record_number,
                    "sequence_gap",
                );
            }
            None | Some(_) => {}
        }
        if last_sequence.is_none_or(|previous| event.seq > previous) {
            last_sequence = Some(event.seq);
        }
        if let Some(previous) = last_time_ns {
            if event.time_ns < previous {
                diagnostics.timestamp_regressions += 1;
                markers.insert("timestamp_regressions".to_owned());
                sample(
                    &mut diagnostics,
                    limits.max_samples,
                    record_number,
                    "timestamp_regression",
                );
            }
        }
        last_time_ns =
            Some(last_time_ns.map_or(event.time_ns, |previous| previous.max(event.time_ns)));

        if event.id.is_empty() || event.id.len() > MAX_ID_BYTES {
            invalid_event(
                &mut diagnostics,
                &mut markers,
                limits.max_samples,
                record_number,
                "invalid_id",
            );
            continue;
        }

        match event.op.as_str() {
            "alloc" => {
                let (size, tag) = match (event.size, event.tag) {
                    (Some(size), Some(tag)) if tag.len() <= MAX_TAG_BYTES => (size, tag),
                    _ => {
                        invalid_event(
                            &mut diagnostics,
                            &mut markers,
                            limits.max_samples,
                            record_number,
                            "invalid_allocation_fields",
                        );
                        continue;
                    }
                };
                if open.contains_key(&event.id) {
                    diagnostics.duplicate_allocations += 1;
                    markers.insert("duplicate_allocations".to_owned());
                    sample(
                        &mut diagnostics,
                        limits.max_samples,
                        record_number,
                        "duplicate_allocation",
                    );
                    continue;
                }
                if open.len() >= limits.max_live_allocations {
                    diagnostics.allocations_ignored_state_limit += 1;
                    markers.insert("live_state_limit_reached".to_owned());
                    sample(
                        &mut diagnostics,
                        limits.max_samples,
                        record_number,
                        "live_state_limit",
                    );
                    continue;
                }

                let class = size_class(size);
                let (tag_key, tag_overflow) = tags.route(&tag);
                let (class_key, class_overflow) = size_classes.route(&class);
                if tag_overflow {
                    diagnostics.tag_attribution_overflows += 1;
                }
                if class_overflow {
                    diagnostics.size_class_attribution_overflows += 1;
                }
                totals.allocation(size);
                tags.get_mut(&tag_key).allocation(size);
                size_classes.get_mut(&class_key).allocation(size);
                open.insert(
                    event.id,
                    OpenAllocation {
                        size,
                        tag,
                        size_class: class,
                        tag_key,
                        size_class_key: class_key,
                        sequence: event.seq,
                        time_ns: event.time_ns,
                    },
                );
            }
            "free" => {
                let Some(allocation) = open.remove(&event.id) else {
                    diagnostics.unmatched_frees += 1;
                    markers.insert("unmatched_frees".to_owned());
                    sample(
                        &mut diagnostics,
                        limits.max_samples,
                        record_number,
                        "unmatched_free",
                    );
                    continue;
                };
                let duration = event.time_ns.saturating_sub(allocation.time_ns);
                totals.free(allocation.size, duration, limits.short_lifetime_ns);
                tags.get_mut(&allocation.tag_key).free(
                    allocation.size,
                    duration,
                    limits.short_lifetime_ns,
                );
                size_classes.get_mut(&allocation.size_class_key).free(
                    allocation.size,
                    duration,
                    limits.short_lifetime_ns,
                );
            }
            _ => invalid_event(
                &mut diagnostics,
                &mut markers,
                limits.max_samples,
                record_number,
                "unknown_operation",
            ),
        }
    }

    let end_time_ns = last_time_ns.unwrap_or(0);
    let mut representative_heap = BinaryHeap::<std::cmp::Reverse<RankedAllocation>>::new();
    for (id, allocation) in &open {
        let age_ns = end_time_ns.saturating_sub(allocation.time_ns);
        totals.open_at_end(age_ns, limits.suspected_leak_age_ns, allocation.size);
        tags.get_mut(&allocation.tag_key).open_at_end(
            age_ns,
            limits.suspected_leak_age_ns,
            allocation.size,
        );
        size_classes
            .get_mut(&allocation.size_class_key)
            .open_at_end(age_ns, limits.suspected_leak_age_ns, allocation.size);
        if limits.max_samples > 0 {
            let candidate = RankedAllocation(LiveAllocation {
                id: id.clone(),
                tag: allocation.tag.clone(),
                size: allocation.size,
                size_class: allocation.size_class.clone(),
                allocation_sequence: allocation.sequence,
                allocation_time_ns: allocation.time_ns,
                age_ns,
                suspected_leak: age_ns >= limits.suspected_leak_age_ns,
            });
            if representative_heap.len() < limits.max_samples {
                representative_heap.push(std::cmp::Reverse(candidate));
            } else if representative_heap
                .peek()
                .is_some_and(|worst| candidate > worst.0)
            {
                representative_heap.pop();
                representative_heap.push(std::cmp::Reverse(candidate));
            }
        }
    }
    let mut representatives: Vec<_> = representative_heap
        .into_iter()
        .map(|std::cmp::Reverse(ranked)| ranked.0)
        .collect();
    representatives.sort_by(|left, right| {
        right
            .age_ns
            .cmp(&left.age_ns)
            .then_with(|| right.size.cmp(&left.size))
            .then_with(|| left.id.cmp(&right.id))
    });
    let representatives_truncated = open.len() > limits.max_samples;
    if !open.is_empty() {
        markers.insert("open_lifetimes_at_eof".to_owned());
    }
    if representatives_truncated {
        markers.insert("representatives_truncated".to_owned());
    }
    if diagnostics.allocations_ignored_state_limit > 0 {
        markers.insert("untracked_allocations".to_owned());
    }
    if diagnostics.tag_attribution_overflows > 0 {
        markers.insert("tag_attribution_overflow".to_owned());
    }
    if diagnostics.size_class_attribution_overflows > 0 {
        markers.insert("size_class_attribution_overflow".to_owned());
    }
    if diagnostics.invalid_records > 0
        || diagnostics.duplicate_allocations > 0
        || diagnostics.unmatched_frees > 0
        || diagnostics.allocations_ignored_state_limit > 0
        || diagnostics.sequence_gap_events > 0
        || diagnostics.duplicate_sequences > 0
        || diagnostics.out_of_order_sequences > 0
        || diagnostics.timestamp_regressions > 0
        || event_limit_reached
    {
        markers.insert("reconstruction_uncertain".to_owned());
    }

    let tag_reports = tags.report();
    let class_reports = size_classes.report();
    let churn_findings = churn_findings(&tag_reports, "tag")
        .into_iter()
        .chain(churn_findings(&class_reports, "size_class"))
        .collect();
    let retention = RetentionFindings {
        live_allocations_at_end: totals.current_live_allocations,
        live_bytes_at_end: totals.current_live_bytes,
        suspected_leak_allocations: totals.suspected_leak_count,
        suspected_leak_bytes: totals.suspected_leak_bytes,
        representatives_truncated,
        representative_long_lived: representatives,
    };
    let global_accounting_exact = diagnostics.invalid_records == 0
        && diagnostics.duplicate_allocations == 0
        && diagnostics.unmatched_frees == 0
        && diagnostics.allocations_ignored_state_limit == 0
        && diagnostics.sequence_gap_events == 0
        && diagnostics.duplicate_sequences == 0
        && diagnostics.out_of_order_sequences == 0
        && !event_limit_reached;
    let lifetime_timing_exact = global_accounting_exact && diagnostics.timestamp_regressions == 0;
    let attribution_complete = diagnostics.tag_attribution_overflows == 0
        && diagnostics.size_class_attribution_overflows == 0;

    Ok(Report {
        report_version: 1,
        limits,
        input: InputSummary {
            records_processed,
            decoded_events,
            allocation_events,
            free_events,
            input_exhausted,
            event_limit_reached,
        },
        totals,
        diagnostics,
        per_tag: tag_reports,
        per_size_class: class_reports,
        churn_findings,
        retention,
        uncertainty_markers: markers.into_iter().collect(),
        global_accounting_exact,
        lifetime_timing_exact,
        attribution_complete,
    })
}

/// Convenience adapter for callers that already have a JSONL string.
pub fn analyze_jsonl(input: &str, config: AnalyzerConfig) -> Result<Report, AnalyzeError> {
    analyze_reader(Cursor::new(input.as_bytes()), config)
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
    line: &mut Vec<u8>,
) -> io::Result<BoundedLine> {
    line.clear();
    let mut saw_byte = false;
    let mut too_long = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return if saw_byte {
                Ok(BoundedLine::Line { too_long })
            } else {
                Ok(BoundedLine::Eof)
            };
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let consumed = newline.map_or(available.len(), |position| position + 1);
        saw_byte = true;
        if !too_long {
            let copy = consumed.min(max_bytes.saturating_sub(line.len()));
            line.extend_from_slice(&available[..copy]);
            too_long = copy < consumed;
        }
        reader.consume(consumed);
        if newline.is_some() {
            return Ok(BoundedLine::Line { too_long });
        }
    }
}

fn invalid_event(
    diagnostics: &mut Diagnostics,
    markers: &mut BTreeSet<String>,
    max_samples: usize,
    record: u64,
    code: &'static str,
) {
    diagnostics.invalid_records += 1;
    markers.insert("invalid_records".to_owned());
    sample(diagnostics, max_samples, record, code);
}

fn sample(diagnostics: &mut Diagnostics, max_samples: usize, record: u64, code: &'static str) {
    if diagnostics.samples.len() < max_samples {
        diagnostics.samples.push(DiagnosticSample { record, code });
    }
}

fn lifetime_bucket(duration_ns: u64) -> usize {
    if duration_ns <= 1 {
        0
    } else {
        (u64::BITS - 1 - duration_ns.leading_zeros()) as usize
    }
}

fn size_class(size: u64) -> String {
    if size == 0 {
        return "0".to_owned();
    }
    if size <= 8 {
        return "1-8".to_owned();
    }
    let upper = size.checked_next_power_of_two().unwrap_or(1u64 << 63);
    let lower = (upper / 2).saturating_add(1);
    if size > (1u64 << 63) {
        format!("{}+", 1u64 << 63)
    } else {
        format!("{lower}-{upper}")
    }
}

fn churn_findings(attributions: &[Attribution], dimension: &'static str) -> Vec<ChurnFinding> {
    attributions
        .iter()
        .filter(|attribution| attribution.metrics.short_lived_count > 0)
        .map(|attribution| ChurnFinding {
            dimension,
            key: attribution.key.clone(),
            overflow_bucket: attribution.overflow_bucket,
            short_lived_count: attribution.metrics.short_lived_count,
            short_lived_bytes: attribution.metrics.short_lived_bytes,
            allocated_bytes: attribution.metrics.allocated_bytes,
            completed_lifetimes: attribution.metrics.completed_lifetimes,
        })
        .collect()
}
