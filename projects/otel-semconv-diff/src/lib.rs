use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Schema {
    pub schema_version: u32,
    pub release: String,
    pub conventions: Vec<Convention>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Convention {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    #[serde(rename = "type")]
    pub value_type: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Attribute,
    Metric,
    Event,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Breaking,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rules {
    pub added: Severity,
    pub removed: Severity,
    pub renamed: Severity,
    pub type_changed: Severity,
    pub minor: Severity,
}
impl Default for Rules {
    fn default() -> Self {
        Self {
            added: Severity::Info,
            removed: Severity::Breaking,
            renamed: Severity::Warning,
            type_changed: Severity::Breaking,
            minor: Severity::Warning,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Change {
    pub classification: String,
    pub kind: Kind,
    pub id: String,
    pub old_name: Option<String>,
    pub new_name: Option<String>,
    pub old_type: Option<String>,
    pub new_type: Option<String>,
    pub severity: Severity,
    pub migration: Option<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub old_release: String,
    pub new_release: String,
    pub compatible: bool,
    pub changes: Vec<Change>,
}

#[derive(Debug)]
pub enum Error {
    Json(serde_json::Error),
    Invalid(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json(e) => write!(f, "{e}"),
            Self::Invalid(e) => write!(f, "{e}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

pub fn parse(input: &str) -> Result<Schema, Error> {
    let schema: Schema = serde_json::from_str(input)?;
    validate(&schema)?;
    Ok(schema)
}
fn normalize_type(value: &str) -> String {
    let compact = value.to_ascii_lowercase().replace(' ', "");
    match compact.as_str() {
        "str" | "string" => "string".into(),
        "bool" | "boolean" => "boolean".into(),
        "int" | "int64" | "integer" => "integer".into(),
        "double" | "float" | "float64" | "number" => "number".into(),
        "string[]" | "array<string>" => "array<string>".into(),
        "int[]" | "integer[]" | "array<integer>" => "array<integer>".into(),
        _ => compact,
    }
}
fn validate(schema: &Schema) -> Result<(), Error> {
    if schema.schema_version != 1 {
        return Err(Error::Invalid(format!(
            "unsupported schema_version {}",
            schema.schema_version
        )));
    }
    if schema.release.trim().is_empty() {
        return Err(Error::Invalid("release must not be empty".into()));
    }
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    for item in &schema.conventions {
        if item.id.trim().is_empty()
            || item.name.trim().is_empty()
            || item.value_type.trim().is_empty()
        {
            return Err(Error::Invalid(
                "convention id, name, and type must not be empty".into(),
            ));
        }
        if !ids.insert(item.id.as_str()) {
            return Err(Error::Invalid(format!(
                "duplicate convention id {}",
                item.id
            )));
        }
        let key = (item.kind, item.name.to_ascii_lowercase());
        if !names.insert(key) {
            return Err(Error::Invalid(format!(
                "duplicate convention name {}",
                item.name
            )));
        }
    }
    Ok(())
}
pub fn compare(old: &Schema, new: &Schema, rules: &Rules) -> Result<Report, Error> {
    validate(old)?;
    validate(new)?;
    let mut old_by: BTreeMap<&str, &Convention> =
        old.conventions.iter().map(|c| (c.id.as_str(), c)).collect();
    let new_by: BTreeMap<&str, &Convention> =
        new.conventions.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut alias_to_id: HashMap<&str, &str> = HashMap::new();
    for c in &new.conventions {
        for alias in &c.aliases {
            if alias_to_id.insert(alias.as_str(), c.id.as_str()).is_some() {
                return Err(Error::Invalid(format!("ambiguous alias {alias}")));
            }
        }
    }
    let mut changes = Vec::new();
    for (id, before) in old_by.iter_mut() {
        let after = new_by.get(id).copied().or_else(|| {
            alias_to_id
                .get(before.name.as_str())
                .and_then(|new_id| new_by.get(new_id).copied())
        });
        let Some(after) = after else {
            changes.push(change("removed", before, None, rules.removed, None));
            continue;
        };
        if before.kind != after.kind {
            changes.push(change("removed", before, None, rules.removed, None));
            changes.push(change("added", after, None, rules.added, None));
            continue;
        }
        let renamed = before.name != after.name;
        let typed = normalize_type(&before.value_type) != normalize_type(&after.value_type);
        if renamed {
            changes.push(Change {
                classification: "renamed".into(),
                kind: before.kind,
                id: before.id.clone(),
                old_name: Some(before.name.clone()),
                new_name: Some(after.name.clone()),
                old_type: Some(normalize_type(&before.value_type)),
                new_type: Some(normalize_type(&after.value_type)),
                severity: rules.renamed,
                migration: Some(format!("{} -> {}", before.name, after.name)),
            });
        }
        if typed {
            changes.push(Change {
                classification: "type_changed".into(),
                kind: before.kind,
                id: before.id.clone(),
                old_name: Some(before.name.clone()),
                new_name: Some(after.name.clone()),
                old_type: Some(normalize_type(&before.value_type)),
                new_type: Some(normalize_type(&after.value_type)),
                severity: rules.type_changed,
                migration: None,
            });
        }
    }
    for (id, after) in &new_by {
        let matched_by_alias = old.conventions.iter().any(|old| {
            after.aliases.iter().any(|alias| alias == &old.name)
                || alias_to_id.get(old.name.as_str()) == Some(id)
        });
        if !old.conventions.iter().any(|c| c.id == **id) && !matched_by_alias {
            changes.push(change("added", after, None, rules.added, None));
        }
    }
    changes.sort_by(|a, b| {
        (&a.kind, &a.id, &a.classification).cmp(&(&b.kind, &b.id, &b.classification))
    });
    let compatible = !changes.iter().any(|c| c.severity == Severity::Breaking);
    Ok(Report {
        old_release: old.release.clone(),
        new_release: new.release.clone(),
        compatible,
        changes,
    })
}
fn change(
    classification: &str,
    c: &Convention,
    old: Option<&Convention>,
    severity: Severity,
    migration: Option<String>,
) -> Change {
    Change {
        classification: classification.into(),
        kind: c.kind,
        id: c.id.clone(),
        old_name: old.map(|v| v.name.clone()),
        new_name: Some(c.name.clone()),
        old_type: old.map(|v| normalize_type(&v.value_type)),
        new_type: Some(normalize_type(&c.value_type)),
        severity,
        migration,
    }
}
