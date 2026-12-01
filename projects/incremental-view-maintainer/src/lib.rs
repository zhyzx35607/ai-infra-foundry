use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub type Row = BTreeMap<String, Value>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    String,
    Integer,
    Number,
    Boolean,
    Json,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: FieldType,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelationSchema {
    pub name: String,
    pub fields: Vec<Field>,
    #[serde(default)]
    pub key: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Define {
        schema: RelationSchema,
    },
    Delta {
        relation: String,
        changes: Vec<RowDelta>,
    },
    Aggregate {
        name: String,
        relation: String,
        group_by: Vec<String>,
        measures: Vec<Measure>,
    },
    Join {
        name: String,
        left: String,
        right: String,
        left_key: String,
        right_key: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RowDelta {
    pub row: Row,
    pub weight: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Measure {
    Count,
    Sum { field: String },
    Min { field: String },
    Max { field: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub batch: u64,
    pub changes: usize,
    pub views: BTreeMap<String, Vec<ViewRow>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ViewRow {
    pub row: Row,
    pub multiplicity: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EngineError {
    Invalid(String),
    Underflow(String),
    Overflow(String),
    Unknown(String),
    Limit(String),
}
impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for EngineError {}

#[derive(Clone, Default)]
pub struct Engine {
    schemas: BTreeMap<String, RelationSchema>,
    rows: BTreeMap<String, BTreeMap<String, (Row, u64)>>,
    views: BTreeMap<String, View>,
    batch: u64,
}
#[derive(Clone)]
enum View {
    Aggregate {
        relation: String,
        group_by: Vec<String>,
        measures: Vec<Measure>,
    },
    Join {
        left: String,
        right: String,
        left_key: String,
        right_key: String,
    },
}

impl Engine {
    pub fn apply(&mut self, event: Event) -> Result<Snapshot, EngineError> {
        if let Event::Define { schema } = event {
            validate_schema(&schema)?;
            if self.schemas.contains_key(&schema.name) {
                return Err(EngineError::Invalid(format!(
                    "duplicate relation {}",
                    schema.name
                )));
            }
            self.rows.insert(schema.name.clone(), BTreeMap::new());
            self.schemas.insert(schema.name.clone(), schema);
            return Ok(self.snapshot(0));
        }
        match event {
            Event::Aggregate {
                name,
                relation,
                group_by,
                measures,
            } => {
                self.require_relation(&relation)?;
                if self.views.contains_key(&name) || measures.is_empty() {
                    return Err(EngineError::Invalid(
                        "duplicate view or empty measures".into(),
                    ));
                }
                for col in &group_by {
                    self.require_field(&relation, col)?;
                }
                for m in &measures {
                    if let Measure::Sum { field }
                    | Measure::Min { field }
                    | Measure::Max { field } = m
                    {
                        self.require_field(&relation, field)?;
                    }
                }
                self.views.insert(
                    name,
                    View::Aggregate {
                        relation,
                        group_by,
                        measures,
                    },
                );
            }
            Event::Join {
                name,
                left,
                right,
                left_key,
                right_key,
            } => {
                self.require_field(&left, &left_key)?;
                self.require_field(&right, &right_key)?;
                if self.views.contains_key(&name) {
                    return Err(EngineError::Invalid("duplicate view".into()));
                }
                self.views.insert(
                    name,
                    View::Join {
                        left,
                        right,
                        left_key,
                        right_key,
                    },
                );
            }
            Event::Delta { relation, changes } => {
                self.require_relation(&relation)?;
                if changes.len() > 100_000 {
                    return Err(EngineError::Limit("batch exceeds 100000 changes".into()));
                }
                let mut staged = self.clone();
                for change in &changes {
                    staged.apply_row_delta(&relation, change)?;
                }
                *self = staged;
                self.batch += 1;
                return Ok(self.snapshot(changes.len()));
            }
            Event::Define { .. } => unreachable!(),
        }
        Ok(self.snapshot(0))
    }
    fn require_relation(&self, n: &str) -> Result<(), EngineError> {
        if self.schemas.contains_key(n) {
            Ok(())
        } else {
            Err(EngineError::Unknown(format!("relation {n}")))
        }
    }
    fn require_field(&self, r: &str, f: &str) -> Result<(), EngineError> {
        self.require_relation(r)?;
        if self.schemas[r].fields.iter().any(|x| x.name == f) {
            Ok(())
        } else {
            Err(EngineError::Invalid(format!("unknown field {r}.{f}")))
        }
    }
    fn apply_row_delta(&mut self, relation: &str, d: &RowDelta) -> Result<(), EngineError> {
        if d.weight == 0 {
            return Err(EngineError::Invalid("zero delta weight".into()));
        }
        validate_row(&self.schemas[relation], &d.row)?;
        let id = row_id(&self.schemas[relation], &d.row)?;
        let table = self.rows.get_mut(relation).unwrap();
        let old = table.get(&id).map(|x| x.1).unwrap_or(0);
        let next = if d.weight < 0 {
            old.checked_sub(d.weight.unsigned_abs())
                .ok_or_else(|| EngineError::Underflow(format!("row underflow in {relation}")))?
        } else {
            old.checked_add(d.weight as u64)
                .ok_or_else(|| EngineError::Overflow("row multiplicity".into()))?
        };
        if next == 0 {
            table.remove(&id);
        } else {
            table.insert(id, (d.row.clone(), next));
        }
        Ok(())
    }
    fn snapshot(&self, changes: usize) -> Snapshot {
        let mut views = BTreeMap::new();
        for (name, view) in &self.views {
            views.insert(name.clone(), self.compute(view));
        }
        Snapshot {
            batch: self.batch,
            changes,
            views,
        }
    }
    pub fn current_views(&self) -> BTreeMap<String, Vec<ViewRow>> {
        self.snapshot(0).views
    }
    fn compute(&self, v: &View) -> Vec<ViewRow> {
        match v {
            View::Join {
                left,
                right,
                left_key,
                right_key,
            } => {
                let mut out = BTreeMap::<String, ViewRow>::new();
                for (lr, lm) in self.rows[left].values() {
                    for (rr, rm) in self.rows[right].values() {
                        if lr.get(left_key) == rr.get(right_key) {
                            let mut row = Row::new();
                            for (k, x) in lr {
                                row.insert(format!("left.{k}"), x.clone());
                            }
                            for (k, x) in rr {
                                row.insert(format!("right.{k}"), x.clone());
                            }
                            let mult = lm.saturating_mul(*rm);
                            let id = serde_json::to_string(&row).unwrap();
                            if let Some(x) = out.get_mut(&id) {
                                x.multiplicity = x.multiplicity.saturating_add(mult);
                            } else {
                                out.insert(
                                    id,
                                    ViewRow {
                                        row,
                                        multiplicity: mult,
                                    },
                                );
                            }
                        }
                    }
                }
                out.into_values().collect()
            }
            View::Aggregate {
                relation,
                group_by,
                measures,
            } => {
                let mut groups = BTreeMap::<String, (Row, u64, Vec<Vec<(Value, u64)>>)>::new();
                for (row, mult) in self.rows[relation].values() {
                    let mut key = Row::new();
                    for c in group_by {
                        key.insert(c.clone(), row[c].clone());
                    }
                    let id = serde_json::to_string(&key).unwrap();
                    let g = groups
                        .entry(id)
                        .or_insert_with(|| (key, 0, vec![Vec::new(); measures.len()]));
                    g.1 = g.1.saturating_add(*mult);
                    for (i, m) in measures.iter().enumerate() {
                        match m {
                            Measure::Count => {}
                            Measure::Sum { field } => {
                                let n = as_i64(&row[field]).unwrap_or(0);
                                let entry = &mut g.2[i];
                                if let Some((_, c)) =
                                    entry.iter_mut().find(|(v, _)| as_i64(v) == Some(n))
                                {
                                    *c = c.saturating_add(*mult);
                                } else {
                                    entry.push((Value::Number(n.into()), *mult));
                                }
                            }
                            Measure::Min { field } | Measure::Max { field } => {
                                let x = row[field].clone();
                                let e = &mut g.2[i];
                                if let Some((_, c)) = e.iter_mut().find(|(v, _)| *v == x) {
                                    *c = c.saturating_add(*mult);
                                } else {
                                    e.push((x, *mult));
                                }
                            }
                        }
                    }
                }
                groups
                    .into_values()
                    .map(|(mut row, count, vals)| {
                        for (i, m) in measures.iter().enumerate() {
                            let (n, x) = match m {
                                Measure::Count => {
                                    (format!("count_{i}"), Value::Number(count.into()))
                                }
                                Measure::Sum { .. } => (
                                    format!("sum_{i}"),
                                    Value::Number(
                                        vals[i]
                                            .iter()
                                            .map(|(v, c)| {
                                                as_i64(v).unwrap_or(0).saturating_mul(*c as i64)
                                            })
                                            .fold(0i64, i64::saturating_add)
                                            .into(),
                                    ),
                                ),
                                Measure::Min { .. } => (
                                    format!("min_{i}"),
                                    vals[i]
                                        .iter()
                                        .map(|(v, _)| v)
                                        .min_by(|a, b| a.to_string().cmp(&b.to_string()))
                                        .cloned()
                                        .unwrap_or(Value::Null),
                                ),
                                Measure::Max { .. } => (
                                    format!("max_{i}"),
                                    vals[i]
                                        .iter()
                                        .map(|(v, _)| v)
                                        .max_by(|a, b| a.to_string().cmp(&b.to_string()))
                                        .cloned()
                                        .unwrap_or(Value::Null),
                                ),
                            };
                            row.insert(n, x);
                        }
                        ViewRow {
                            row,
                            multiplicity: 1,
                        }
                    })
                    .collect()
            }
        }
    }
}
fn validate_schema(s: &RelationSchema) -> Result<(), EngineError> {
    if s.name.is_empty() || s.fields.is_empty() {
        return Err(EngineError::Invalid(
            "schema requires name and fields".into(),
        ));
    }
    let mut names = BTreeSet::new();
    for f in &s.fields {
        if f.name.is_empty() || !names.insert(&f.name) {
            return Err(EngineError::Invalid("empty or duplicate field".into()));
        }
    }
    for k in &s.key {
        if !names.contains(k) {
            return Err(EngineError::Invalid(format!("unknown key field {k}")));
        }
    }
    Ok(())
}
fn validate_row(s: &RelationSchema, r: &Row) -> Result<(), EngineError> {
    if r.len() != s.fields.len() {
        return Err(EngineError::Invalid(format!(
            "row for {} has wrong field count",
            s.name
        )));
    }
    for f in &s.fields {
        let v = r
            .get(&f.name)
            .ok_or_else(|| EngineError::Invalid(format!("missing {}", f.name)))?;
        let ok = match f.kind {
            FieldType::String => v.is_string(),
            FieldType::Integer => v.as_i64().is_some(),
            FieldType::Number => v.is_number(),
            FieldType::Boolean => v.is_boolean(),
            FieldType::Json => true,
        };
        if !ok {
            return Err(EngineError::Invalid(format!("wrong type for {}", f.name)));
        }
    }
    Ok(())
}
fn row_id(s: &RelationSchema, r: &Row) -> Result<String, EngineError> {
    let identity = if s.key.is_empty() {
        r.clone()
    } else {
        let mut k = Row::new();
        for f in &s.key {
            k.insert(f.clone(), r[f].clone());
        }
        k
    };
    Ok(serde_json::to_string(&identity).unwrap())
}
fn as_i64(v: &Value) -> Option<i64> {
    v.as_i64()
}
