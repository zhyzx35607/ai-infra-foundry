use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

pub const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_FIELDS: usize = 100_000;
pub const MAX_DEPTH: usize = 64;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub schema_version: u32,
    pub future: Future,
    #[serde(default)]
    pub thresholds: Thresholds,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Future {
    pub name: String,
    #[serde(default)]
    pub source: Option<String>,
    pub states: Vec<State>,
    #[serde(default)]
    pub await_points: Vec<AwaitPoint>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub id: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub fields: Vec<Field>,
}

#[derive(Debug, Deserialize)]
pub struct Field {
    pub name: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub live_across: Vec<String>,
    #[serde(flatten)]
    pub layout: Layout,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Layout {
    Scalar { size: u64, align: u64 },
    Unknown { reason: String },
    Struct { fields: Vec<Field> },
    Array { element: Box<Layout>, len: u64 },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AwaitPoint {
    pub id: String,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Thresholds {
    pub state_bytes: u64,
    pub capture_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub future: String,
    pub source: Option<String>,
    pub states: Vec<StateReport>,
    pub retained_captures: Vec<CaptureReport>,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Serialize)]
pub struct StateReport {
    pub id: String,
    pub source: Option<String>,
    pub size_bytes: Option<u64>,
    pub align_bytes: Option<u64>,
    pub unknown_fields: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct CaptureReport {
    pub state: String,
    pub field: String,
    pub await_points: Vec<String>,
    pub size_bytes: Option<u64>,
    pub source: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub kind: String,
    pub state: String,
    pub field: Option<String>,
    pub measured_bytes: Option<u64>,
    pub threshold_bytes: u64,
    pub source: Option<String>,
    pub message: String,
}

#[derive(Debug)]
pub enum Error {
    InputTooLarge,
    Json(serde_json::Error),
    Invalid(String),
    UnsupportedVersion(u32),
    Overflow,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InputTooLarge => write!(f, "input exceeds {MAX_INPUT_BYTES} byte limit"),
            Self::Json(e) => write!(f, "invalid JSON input: {e}"),
            Self::Invalid(e) => write!(f, "invalid input: {e}"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported schema_version {v}; expected 1"),
            Self::Overflow => write!(f, "layout size overflow"),
        }
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Copy)]
struct Measured {
    size: u64,
    align: u64,
}

pub fn analyze_bytes(bytes: &[u8]) -> Result<Report, Error> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(Error::InputTooLarge);
    }
    let input: Input = serde_json::from_slice(bytes).map_err(Error::Json)?;
    analyze(input)
}

pub fn analyze(input: Input) -> Result<Report, Error> {
    if input.schema_version != 1 {
        return Err(Error::UnsupportedVersion(input.schema_version));
    }
    if input.future.name.is_empty() {
        return Err(Error::Invalid("future.name must not be empty".into()));
    }
    let mut awaits = BTreeSet::new();
    for point in &input.future.await_points {
        if point.id.is_empty() || !awaits.insert(point.id.as_str()) {
            return Err(Error::Invalid(format!(
                "empty or duplicate await point id {:?}",
                point.id
            )));
        }
    }
    let mut state_ids = BTreeSet::new();
    let total_fields: usize = input.future.states.iter().map(|s| s.fields.len()).sum();
    if total_fields > MAX_FIELDS {
        return Err(Error::Invalid(format!("field limit {MAX_FIELDS} exceeded")));
    }
    let mut states = Vec::new();
    let mut captures = Vec::new();
    let mut findings = Vec::new();
    for state in input.future.states {
        if state.id.is_empty() || !state_ids.insert(state.id.clone()) {
            return Err(Error::Invalid(format!(
                "empty or duplicate state id {:?}",
                state.id
            )));
        }
        let mut names = BTreeSet::new();
        let mut offset = 0u64;
        let mut max_align = 1u64;
        let mut unknown_fields = Vec::new();
        let mut unknown = false;
        for field in &state.fields {
            if field.name.is_empty() || !names.insert(field.name.as_str()) {
                return Err(Error::Invalid(format!(
                    "empty or duplicate field in state {}",
                    state.id
                )));
            }
            for await_id in &field.live_across {
                if !awaits.contains(await_id.as_str()) {
                    return Err(Error::Invalid(format!(
                        "field {} references unknown await point {await_id}",
                        field.name
                    )));
                }
            }
            let measured = measure(&field.layout, 0).map_err(|e| match e {
                MeasureError::Overflow => Error::Overflow,
                MeasureError::Invalid(s) => Error::Invalid(s),
            })?;
            if let Some(m) = measured {
                offset = align_up(offset, m.align)
                    .ok_or(Error::Overflow)?
                    .checked_add(m.size)
                    .ok_or(Error::Overflow)?;
                max_align = max_align.max(m.align);
                if !field.live_across.is_empty() {
                    captures.push(CaptureReport {
                        state: state.id.clone(),
                        field: field.name.clone(),
                        await_points: sorted_unique(&field.live_across),
                        size_bytes: Some(m.size),
                        source: field
                            .source
                            .clone()
                            .or_else(|| state.source.clone())
                            .or_else(|| input.future.source.clone()),
                    });
                    if input.thresholds.capture_bytes > 0
                        && m.size >= input.thresholds.capture_bytes
                    {
                        findings.push(Finding {
                            kind: "large_capture".into(),
                            state: state.id.clone(),
                            field: Some(field.name.clone()),
                            measured_bytes: Some(m.size),
                            threshold_bytes: input.thresholds.capture_bytes,
                            source: field
                                .source
                                .clone()
                                .or_else(|| state.source.clone())
                                .or_else(|| input.future.source.clone()),
                            message: format!(
                                "field retained across await occupies {} bytes",
                                m.size
                            ),
                        });
                    }
                }
            } else {
                unknown = true;
                unknown_fields.push(field.name.clone());
                if !field.live_across.is_empty() {
                    captures.push(CaptureReport {
                        state: state.id.clone(),
                        field: field.name.clone(),
                        await_points: sorted_unique(&field.live_across),
                        size_bytes: None,
                        source: field
                            .source
                            .clone()
                            .or_else(|| state.source.clone())
                            .or_else(|| input.future.source.clone()),
                    });
                    findings.push(Finding {
                        kind: "unknown_capture_size".into(),
                        state: state.id.clone(),
                        field: Some(field.name.clone()),
                        measured_bytes: None,
                        threshold_bytes: input.thresholds.capture_bytes,
                        source: field
                            .source
                            .clone()
                            .or_else(|| state.source.clone())
                            .or_else(|| input.future.source.clone()),
                        message: "field retained across await has unknown layout size".into(),
                    });
                }
            }
        }
        let size = if unknown {
            None
        } else {
            Some(align_up(offset, max_align).ok_or(Error::Overflow)?)
        };
        if input.thresholds.state_bytes > 0
            && size.is_some_and(|n| n >= input.thresholds.state_bytes)
        {
            findings.push(Finding {
                kind: "large_state".into(),
                state: state.id.clone(),
                field: None,
                measured_bytes: size,
                threshold_bytes: input.thresholds.state_bytes,
                source: state.source.clone().or_else(|| input.future.source.clone()),
                message: format!("state occupies {} bytes", size.unwrap_or_default()),
            });
        }
        states.push(StateReport {
            id: state.id,
            source: state.source.or_else(|| input.future.source.clone()),
            size_bytes: size,
            align_bytes: Some(max_align),
            unknown_fields,
        });
    }
    captures.sort_by(|a, b| {
        b.size_bytes
            .unwrap_or(0)
            .cmp(&a.size_bytes.unwrap_or(0))
            .then_with(|| a.state.cmp(&b.state))
            .then_with(|| a.field.cmp(&b.field))
    });
    states.sort_by(|a, b| a.id.cmp(&b.id));
    findings.sort_by(|a, b| {
        a.state
            .cmp(&b.state)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.field.cmp(&b.field))
    });
    Ok(Report {
        schema_version: 1,
        future: input.future.name,
        source: input.future.source,
        states,
        retained_captures: captures,
        findings,
    })
}

fn sorted_unique(values: &[String]) -> Vec<String> {
    values
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
fn align_up(value: u64, align: u64) -> Option<u64> {
    if align == 0 || !align.is_power_of_two() {
        return None;
    }
    value.checked_add(align - 1).map(|n| n & !(align - 1))
}
enum MeasureError {
    Overflow,
    Invalid(String),
}
fn measure(layout: &Layout, depth: usize) -> Result<Option<Measured>, MeasureError> {
    if depth > MAX_DEPTH {
        return Err(MeasureError::Invalid(format!(
            "layout nesting exceeds {MAX_DEPTH}"
        )));
    }
    match layout {
        Layout::Unknown { .. } => Ok(None),
        Layout::Scalar { size, align } => {
            if *align == 0 || !align.is_power_of_two() {
                return Err(MeasureError::Invalid(format!(
                    "alignment {align} must be a nonzero power of two"
                )));
            }
            Ok(Some(Measured {
                size: *size,
                align: *align,
            }))
        }
        Layout::Array { element, len } => match measure(element, depth + 1)? {
            None => Ok(None),
            Some(m) => {
                let stride = align_up(m.size, m.align).ok_or(MeasureError::Overflow)?;
                Ok(Some(Measured {
                    size: stride.checked_mul(*len).ok_or(MeasureError::Overflow)?,
                    align: m.align,
                }))
            }
        },
        Layout::Struct { fields } => {
            if fields.len() > MAX_FIELDS {
                return Err(MeasureError::Invalid(format!(
                    "field limit {MAX_FIELDS} exceeded"
                )));
            }
            let mut offset = 0u64;
            let mut max_align = 1u64;
            let mut seen = BTreeSet::new();
            for f in fields {
                if f.name.is_empty() || !seen.insert(&f.name) {
                    return Err(MeasureError::Invalid(
                        "nested fields must have nonempty unique names".into(),
                    ));
                }
                match measure(&f.layout, depth + 1)? {
                    None => return Ok(None),
                    Some(m) => {
                        offset = align_up(offset, m.align)
                            .ok_or(MeasureError::Overflow)?
                            .checked_add(m.size)
                            .ok_or(MeasureError::Overflow)?;
                        max_align = max_align.max(m.align);
                    }
                }
            }
            Ok(Some(Measured {
                size: align_up(offset, max_align).ok_or(MeasureError::Overflow)?,
                align: max_align,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_limits_and_layouts() {
        assert!(matches!(
            analyze_bytes(&vec![b' '; MAX_INPUT_BYTES + 1]),
            Err(Error::InputTooLarge)
        ));
        assert!(matches!(
            analyze_bytes(br#"{"schema_version":2,"future":{"name":"x","states":[]}}"#),
            Err(Error::UnsupportedVersion(2))
        ));
        assert!(matches!(analyze_bytes(br#"{"schema_version":1,"future":{"name":"x","states":[{"id":"s","fields":[{"name":"x","kind":"scalar","size":4,"align":3}]}]}}"#), Err(Error::Invalid(_))));
    }
    #[test]
    fn nested_layout_aligns_fields() {
        let r=analyze_bytes(br#"{"schema_version":1,"future":{"name":"f","states":[{"id":"s","fields":[{"name":"x","kind":"struct","fields":[{"name":"a","kind":"scalar","size":1,"align":1},{"name":"b","kind":"scalar","size":8,"align":8}]}]}]}}"#).unwrap();
        assert_eq!(r.states[0].size_bytes, Some(16));
    }
}
