//! Static analysis of prompt-cache key policies.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const POLICY_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Policy {
    pub version: u32,
    pub fields: Vec<Field>,
    pub key: KeyPolicy,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Field {
    pub name: String,
    pub dimension: Dimension,
    #[serde(default = "default_true")]
    pub affects_output: bool,
    #[serde(default)]
    pub normalization: Vec<Normalization>,
}

fn default_true() -> bool { true }

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Dimension { Tenant, Model, Tool, Generation, Prompt, Other }

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Normalization {
    Lowercase,
    Trim,
    Truncate { max_chars: usize },
    IntegerBucket { width: u64 },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct KeyPolicy {
    #[serde(default = "default_encoding")]
    pub encoding: Encoding,
    pub components: Vec<String>,
}

fn default_encoding() -> Encoding { Encoding::Json }

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Encoding { Json, Delimited }

#[derive(Clone, Debug, Serialize)]
pub struct Analysis {
    pub version: u32,
    pub policy_valid: bool,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub code: &'static str,
    pub severity: &'static str,
    pub field: Option<String>,
    pub message: String,
    pub counterexample: Option<Counterexample>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Counterexample {
    pub left: BTreeMap<String, Value>,
    pub right: BTreeMap<String, Value>,
    pub left_key: String,
    pub right_key: String,
    pub differing_fields: Vec<String>,
}

pub fn validate(policy: &Policy) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    if policy.version != POLICY_VERSION { errors.push(format!("unsupported policy version {}", policy.version)); }
    let mut fields = BTreeSet::new();
    for field in &policy.fields {
        if field.name.is_empty() { errors.push("field names must not be empty".into()); }
        if !fields.insert(field.name.as_str()) { errors.push(format!("duplicate field {:?}", field.name)); }
        for op in &field.normalization {
            match op {
                Normalization::Truncate { max_chars: 0 } => errors.push(format!("field {:?} has zero truncation limit", field.name)),
                Normalization::IntegerBucket { width: 0 } => errors.push(format!("field {:?} has zero bucket width", field.name)),
                _ => {}
            }
        }
    }
    if policy.key.components.is_empty() { errors.push("key must contain at least one component".into()); }
    let mut components = BTreeSet::new();
    for component in &policy.key.components {
        if !fields.contains(component.as_str()) { errors.push(format!("key references unknown field {component:?}")); }
        if !components.insert(component.as_str()) { errors.push(format!("key repeats field {component:?}")); }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors) }
}

pub fn analyze(policy: &Policy) -> Analysis {
    let validation = validate(policy);
    let mut findings = Vec::new();
    if let Err(errors) = validation {
        for message in errors { findings.push(Finding { code: "invalid_policy", severity: "error", field: None, message, counterexample: None }); }
        return Analysis { version: 1, policy_valid: false, findings };
    }
    let included: BTreeSet<&str> = policy.key.components.iter().map(String::as_str).collect();
    for field in &policy.fields {
        if field.affects_output && !included.contains(field.name.as_str()) {
            let left = baseline(policy);
            let mut right = left.clone();
            right.insert(field.name.clone(), alternative(&field.name, field.dimension));
            findings.push(Finding { code: "omitted_dimension", severity: "error", field: Some(field.name.clone()), message: format!("{} affects output but is absent from the cache key", field.name), counterexample: Some(make_counterexample(policy, left, right)) });
            continue;
        }
        if included.contains(field.name.as_str()) {
            if let Some((left_value, right_value)) = lossy_values(field) {
                let mut left = baseline(policy);
                let mut right = left.clone();
                left.insert(field.name.clone(), left_value);
                right.insert(field.name.clone(), right_value);
                let lkey = cache_key(policy, &left);
                let rkey = cache_key(policy, &right);
                if lkey == rkey {
                    findings.push(Finding { code: "lossy_normalization", severity: "error", field: Some(field.name.clone()), message: format!("normalization maps distinct values of output-affecting field {} to the same key", field.name), counterexample: Some(make_counterexample(policy, left, right)) });
                }
            }
        }
    }
    if policy.key.encoding == Encoding::Delimited {
        if let Some((left, right)) = delimiter_collision(policy) {
            findings.push(Finding { code: "ambiguous_concatenation", severity: "error", field: None, message: "distinct component boundaries produce the same delimiter-encoded key".into(), counterexample: Some(make_counterexample(policy, left, right)) });
        }
    }
    Analysis { version: 1, policy_valid: true, findings }
}

fn baseline(policy: &Policy) -> BTreeMap<String, Value> {
    policy.fields.iter().map(|f| (f.name.clone(), match f.dimension {
        Dimension::Tenant => Value::String("tenant-a".into()), Dimension::Model => Value::String("model-a".into()),
        Dimension::Tool => Value::String("tool-a".into()), Dimension::Generation => Value::Number(1.into()),
        Dimension::Prompt => Value::String("prompt-a".into()), Dimension::Other => Value::String("value-a".into()),
    })).collect()
}

fn alternative(name: &str, dimension: Dimension) -> Value {
    match dimension { Dimension::Generation => Value::Number(2.into()), _ => Value::String(format!("{name}-b")) }
}

fn normalize(field: &Field, value: &Value) -> String {
    let mut text = match value { Value::String(s) => s.clone(), _ => value.to_string() };
    for operation in &field.normalization {
        match operation {
            Normalization::Lowercase => text = text.to_lowercase(),
            Normalization::Trim => text = text.trim().to_owned(),
            Normalization::Truncate { max_chars } => text = text.chars().take(*max_chars).collect(),
            Normalization::IntegerBucket { width } => {
                if let Ok(number) = text.parse::<u64>() { text = ((number / width) * width).to_string(); }
            }
        }
    }
    text
}

fn cache_key(policy: &Policy, request: &BTreeMap<String, Value>) -> String {
    let fields: BTreeMap<&str, &Field> = policy.fields.iter().map(|f| (f.name.as_str(), f)).collect();
    let values: Vec<(String, String)> = policy.key.components.iter().map(|name| (name.clone(), normalize(fields[name.as_str()], &request[name]))).collect();
    match policy.key.encoding {
        Encoding::Json => serde_json::to_string(&values).expect("serializing strings cannot fail"),
        Encoding::Delimited => values.iter().map(|(_, value)| value.as_str()).collect::<Vec<_>>().join(""),
    }
}

fn make_counterexample(policy: &Policy, left: BTreeMap<String, Value>, right: BTreeMap<String, Value>) -> Counterexample {
    let differing_fields = left.iter().filter_map(|(name, value)| (right.get(name) != Some(value)).then_some(name.clone())).collect();
    Counterexample { left_key: cache_key(policy, &left), right_key: cache_key(policy, &right), left, right, differing_fields }
}

fn lossy_values(field: &Field) -> Option<(Value, Value)> {
    match field.normalization.first()? {
        Normalization::Lowercase => Some((Value::String("A".into()), Value::String("a".into()))),
        Normalization::Trim => Some((Value::String("x".into()), Value::String(" x ".into()))),
        Normalization::Truncate { max_chars } => {
            let prefix = "x".repeat(*max_chars);
            Some((Value::String(prefix.clone()), Value::String(format!("{prefix}y"))))
        }
        Normalization::IntegerBucket { width } => Some((Value::Number(0.into()), Value::Number((*width - 1).into()))),
    }
}

fn delimiter_collision(policy: &Policy) -> Option<(BTreeMap<String, Value>, BTreeMap<String, Value>)> {
    if policy.key.components.len() < 2 { return None; }
    let mut left = baseline(policy);
    let mut right = left.clone();
    let first = &policy.key.components[0];
    let second = &policy.key.components[1];
    left.insert(first.clone(), Value::String("a".into()));
    left.insert(second.clone(), Value::String("bc".into()));
    right.insert(first.clone(), Value::String("ab".into()));
    right.insert(second.clone(), Value::String("c".into()));
    (cache_key(policy, &left) == cache_key(policy, &right)).then_some((left, right))
}
