use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Profile { pub version: String, pub attributes: BTreeSet<String> }

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Transform { Identity, Stringify, IntegerToString, SecondsToMilliseconds }

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Rule { pub id: String, pub source: String, pub target: String, pub transform: Transform, #[serde(default)] pub lossy: bool }

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CollisionPolicy { KeepTarget, PreferRule, Error }

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Migration { pub schema_version: u32, pub source: Profile, pub target: Profile, pub rules: Vec<Rule>, pub collision_policy: CollisionPolicy }

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Diagnostic { pub code: String, pub rule_id: Option<String>, pub attribute: String, pub source_attribute: Option<String>, pub message: String, pub existing_value: Option<Value>, pub incoming_value: Option<Value>, pub lossy: bool }

#[derive(Clone, Debug, Serialize)]
pub struct SpanResult { pub span: Value, pub diagnostics: Vec<Diagnostic> }

#[derive(Debug)]
pub enum Error { Json(serde_json::Error), Invalid(String), Io(std::io::Error) }
impl std::fmt::Display for Error { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { match self { Self::Json(e) => write!(f,"{e}"), Self::Invalid(e) => write!(f,"{e}"), Self::Io(e) => write!(f,"{e}") } } }
impl std::error::Error for Error {}
impl From<serde_json::Error> for Error { fn from(e: serde_json::Error) -> Self { Self::Json(e) } }
impl From<std::io::Error> for Error { fn from(e: std::io::Error) -> Self { Self::Io(e) } }

impl Migration {
    pub fn validate(&self) -> Result<(), Error> {
        if self.schema_version != 1 { return Err(Error::Invalid(format!("unsupported migration schema_version {}", self.schema_version))); }
        if self.source.version.trim().is_empty() || self.target.version.trim().is_empty() { return Err(Error::Invalid("profile versions must not be empty".into())); }
        let mut ids = BTreeSet::new(); let mut sources = BTreeSet::new();
        for rule in &self.rules {
            if rule.id.trim().is_empty() || rule.source.trim().is_empty() || rule.target.trim().is_empty() { return Err(Error::Invalid("rule id, source, and target must not be empty".into())); }
            if !ids.insert(&rule.id) { return Err(Error::Invalid(format!("duplicate rule id {}", rule.id))); }
            if !sources.insert(&rule.source) { return Err(Error::Invalid(format!("multiple rules for source {}", rule.source))); }
            if !self.source.attributes.contains(&rule.source) { return Err(Error::Invalid(format!("rule {} source is absent from source profile", rule.id))); }
            if !self.target.attributes.contains(&rule.target) { return Err(Error::Invalid(format!("rule {} target is absent from target profile", rule.id))); }
        }
        Ok(())
    }
}

fn apply_transform(value: &Value, transform: &Transform) -> Result<(Value, bool), String> {
    match transform {
        Transform::Identity => Ok((value.clone(), false)),
        Transform::Stringify => Ok((Value::String(match value { Value::String(s) => s.clone(), _ => value.to_string() }), !value.is_string())),
        Transform::IntegerToString => value.as_i64().map(|n| (Value::String(n.to_string()), false)).ok_or_else(|| "expected signed integer".into()),
        Transform::SecondsToMilliseconds => value.as_f64().filter(|n| n.is_finite()).map(|n| ((n * 1000.0).round(), true)).map(|(n, loss)| (serde_json::Number::from_f64(n).map(Value::Number).unwrap_or(Value::Null), loss)).ok_or_else(|| "expected finite number".into()),
    }
}

pub fn transform_span(span: &Value, migration: &Migration) -> Result<SpanResult, Error> {
    migration.validate()?;
    let mut span = span.clone();
    let object = span.as_object_mut().ok_or_else(|| Error::Invalid("each JSONL record must be an object".into()))?;
    let attrs = object.get_mut("attributes").ok_or_else(|| Error::Invalid("span is missing attributes object".into()))?.as_object_mut().ok_or_else(|| Error::Invalid("span attributes must be an object".into()))?;
    let by_source: BTreeMap<&str, &Rule> = migration.rules.iter().map(|r| (r.source.as_str(), r)).collect();
    let mut diagnostics = Vec::new();
    let mut pending = Vec::new();
    for (source, rule) in &by_source {
        let Some(value) = attrs.get(*source).cloned() else { continue };
        match apply_transform(&value, &rule.transform) {
            Ok((converted, transform_loss)) => pending.push(((*source).to_string(), rule, value, converted, transform_loss)),
            Err(message) => diagnostics.push(Diagnostic { code: "conversion_failed".into(), rule_id: Some(rule.id.clone()), attribute: rule.target.clone(), source_attribute: Some((*source).into()), message, existing_value: None, incoming_value: Some(value), lossy: rule.lossy }),
        }
    }
    for (source, rule, original, converted, transform_loss) in pending {
        let collision = attrs.get(&rule.target).cloned();
        if let Some(existing) = collision.filter(|_| rule.target != source) {
            diagnostics.push(Diagnostic { code: "collision".into(), rule_id: Some(rule.id.clone()), attribute: rule.target.clone(), source_attribute: Some(source.clone()), message: format!("collision resolved using {:?}", migration.collision_policy), existing_value: Some(existing.clone()), incoming_value: Some(converted.clone()), lossy: rule.lossy || transform_loss });
            if migration.collision_policy == CollisionPolicy::Error { return Err(Error::Invalid(format!("collision on attribute {}", rule.target))); }
            if migration.collision_policy == CollisionPolicy::KeepTarget { attrs.remove(&source); continue; }
        }
        attrs.remove(&source);
        attrs.insert(rule.target.clone(), converted);
        if rule.lossy || transform_loss { diagnostics.push(Diagnostic { code: "lossy_conversion".into(), rule_id: Some(rule.id.clone()), attribute: rule.target.clone(), source_attribute: Some(source), message: format!("converted value from {}", original), existing_value: None, incoming_value: Some(attrs[&rule.target].clone()), lossy: true }); }
    }
    diagnostics.sort_by(|a,b| (&a.attribute,&a.code,&a.rule_id).cmp(&(&b.attribute,&b.code,&b.rule_id)));
    Ok(SpanResult { span, diagnostics })
}

pub fn transform_jsonl<R: BufRead, W: Write>(reader: R, mut writer: W, migration: &Migration) -> Result<(u64, Vec<Diagnostic>), Error> {
    migration.validate()?; let mut count = 0; let mut diagnostics = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line = line?; if line.trim().is_empty() { continue; }
        let value: Value = serde_json::from_str(&line).map_err(|e| Error::Invalid(format!("line {}: {e}", index+1)))?;
        let result = transform_span(&value, migration).map_err(|e| Error::Invalid(format!("line {}: {e}", index+1)))?;
        serde_json::to_writer(&mut writer, &result.span)?; writer.write_all(b"\n")?;
        diagnostics.extend(result.diagnostics); count += 1;
    }
    Ok((count, diagnostics))
}

pub fn summarize(diagnostics: &[Diagnostic]) -> BTreeMap<String, u64> { let mut counts = BTreeMap::new(); for d in diagnostics { *counts.entry(d.code.clone()).or_insert(0) += 1; } counts }

pub fn diagnostics_json(diagnostics: &[Diagnostic]) -> Result<String, Error> { Ok(serde_json::to_string_pretty(diagnostics)?) }

pub fn read_migration<R: std::io::Read>(reader: R) -> Result<Migration, Error> { let migration: Migration = serde_json::from_reader(reader)?; migration.validate()?; Ok(migration) }

pub fn attributes_object(span: &Value) -> Option<&Map<String, Value>> { span.get("attributes")?.as_object() }
