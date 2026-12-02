use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub type Row = BTreeMap<String, Value>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diff<K, V> {
    pub key: K,
    pub value: V,
    pub weight: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineError {
    Invalid(String),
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

pub fn consolidate<K: Ord + Clone, V: Clone + Serialize>(
    records: impl IntoIterator<Item = Diff<K, V>>,
) -> Result<Vec<Diff<K, V>>, EngineError> {
    let mut totals = BTreeMap::<(K, String), (V, i64)>::new();
    for record in records {
        let encoded = serde_json::to_string(&record.value)
            .map_err(|error| EngineError::Invalid(error.to_string()))?;
        let key = (record.key, encoded);
        let total = totals.entry(key).or_insert((record.value, 0));
        total.1 = total
            .1
            .checked_add(record.weight)
            .ok_or_else(|| EngineError::Overflow("consolidated weight".into()))?;
    }
    Ok(totals
        .into_iter()
        .filter_map(|((key, _), (value, weight))| {
            (weight != 0).then_some(Diff { key, value, weight })
        })
        .collect())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Source {
        name: String,
        key: Vec<String>,
        batch: Vec<RowDelta>,
    },
    Map {
        name: String,
        input: String,
        field: String,
        as_field: String,
    },
    Filter {
        name: String,
        input: String,
        field: String,
        equals: Value,
    },
    GroupCount {
        name: String,
        input: String,
        by: Vec<String>,
    },
    Join {
        name: String,
        left: String,
        right: String,
        left_key: String,
        right_key: String,
    },
    Run {
        steps: Vec<Vec<SourceUpdate>>,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RowDelta {
    pub row: Row,
    pub weight: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SourceUpdate {
    pub source: String,
    pub changes: Vec<RowDelta>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub step: usize,
    pub views: BTreeMap<String, Vec<WeightedRow>>,
    pub emitted: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct WeightedRow {
    pub row: Row,
    pub weight: i64,
}

#[derive(Clone)]
enum Operator {
    Source {
        key: Vec<String>,
    },
    Map {
        input: String,
        field: String,
        as_field: String,
    },
    Filter {
        input: String,
        field: String,
        equals: Value,
    },
    GroupCount {
        input: String,
        by: Vec<String>,
    },
    Join {
        left: String,
        right: String,
        left_key: String,
        right_key: String,
    },
}
#[derive(Clone, Default)]
pub struct Engine {
    ops: BTreeMap<String, Operator>,
    order: Vec<String>,
    sources: BTreeMap<String, BTreeMap<String, (Row, i64)>>,
    arrangements: BTreeMap<String, BTreeMap<String, (Row, i64)>>,
    group_counts: BTreeMap<String, BTreeMap<String, (Row, i64)>>,
    step: usize,
    max_updates: usize,
}
impl Engine {
    pub fn new(max_updates: usize) -> Result<Self, EngineError> {
        if max_updates == 0 {
            return Err(EngineError::Limit("update buffer must be nonzero".into()));
        }
        Ok(Self {
            max_updates,
            ..Self::default()
        })
    }
    pub fn define(&mut self, event: Event) -> Result<(), EngineError> {
        let (name, op) = match event {
            Event::Source { name, key, batch } => {
                if !batch.is_empty() {
                    return Err(EngineError::Invalid(
                        "sources are defined with an empty initial batch".into(),
                    ));
                }
                (name, Operator::Source { key })
            }
            Event::Map {
                name,
                input,
                field,
                as_field,
            } => {
                self.require(&input)?;
                (
                    name,
                    Operator::Map {
                        input,
                        field,
                        as_field,
                    },
                )
            }
            Event::Filter {
                name,
                input,
                field,
                equals,
            } => {
                self.require(&input)?;
                (
                    name,
                    Operator::Filter {
                        input,
                        field,
                        equals,
                    },
                )
            }
            Event::GroupCount { name, input, by } => {
                self.require(&input)?;
                (name, Operator::GroupCount { input, by })
            }
            Event::Join {
                name,
                left,
                right,
                left_key,
                right_key,
            } => {
                self.require(&left)?;
                self.require(&right)?;
                (
                    name,
                    Operator::Join {
                        left,
                        right,
                        left_key,
                        right_key,
                    },
                )
            }
            Event::Run { .. } => return Err(EngineError::Invalid("run is not an operator".into())),
        };
        if name.is_empty() || self.ops.contains_key(&name) {
            return Err(EngineError::Invalid(format!(
                "empty or duplicate operator {name}"
            )));
        }
        if matches!(op, Operator::Source { .. }) {
            self.sources.insert(name.clone(), BTreeMap::new());
        }
        self.arrangements.insert(name.clone(), BTreeMap::new());
        if matches!(op, Operator::GroupCount { .. }) {
            self.group_counts.insert(name.clone(), BTreeMap::new());
        }
        self.order.push(name.clone());
        self.ops.insert(name, op);
        Ok(())
    }
    fn require(&self, name: &str) -> Result<(), EngineError> {
        if self.ops.contains_key(name) {
            Ok(())
        } else {
            Err(EngineError::Unknown(name.into()))
        }
    }
    pub fn run_step(&mut self, updates: Vec<SourceUpdate>) -> Result<Snapshot, EngineError> {
        let mut staged = self.clone();
        let mut all = BTreeMap::<String, Vec<Diff<String, Row>>>::new();
        let mut source_deltas = Vec::new();
        for update in updates {
            let op = staged
                .ops
                .get(&update.source)
                .ok_or_else(|| EngineError::Unknown(update.source.clone()))?;
            let Operator::Source { key } = op else {
                return Err(EngineError::Invalid(format!(
                    "{} is not a source",
                    update.source
                )));
            };
            let source_rows = staged.sources.get_mut(&update.source).unwrap();
            let mut requested = Vec::new();
            for change in update.changes {
                if change.weight == 0 {
                    return Err(EngineError::Invalid("zero weight".into()));
                }
                let identity = identity(&change.row, key)?;
                requested.push(Diff {
                    key: identity,
                    value: change.row,
                    weight: change.weight,
                });
            }
            let deltas = consolidate(requested)?;
            for delta in &deltas {
                let old = source_rows.get(&delta.key).map_or(0, |(_, count)| *count);
                let next = old
                    .checked_add(delta.weight)
                    .ok_or_else(|| EngineError::Overflow("source multiplicity".into()))?;
                if next < 0 {
                    return Err(EngineError::Invalid("source multiplicity underflow".into()));
                }
                if next == 0 {
                    source_rows.remove(&delta.key);
                } else {
                    source_rows.insert(delta.key.clone(), (delta.value.clone(), next));
                }
            }
            source_deltas.push((update.source.clone(), deltas.clone()));
            all.entry(update.source).or_default().extend(deltas);
        }
        for name in staged.order.clone() {
            let op = staged.ops[&name].clone();
            if let Operator::Source { .. } = op {
                continue;
            }
            let delta = match &op {
                Operator::Map {
                    input,
                    field,
                    as_field,
                } => transform(&all, input, |mut row| {
                    if let Some(value) = row.get(field).cloned() {
                        row.insert(as_field.clone(), value);
                    }
                    row
                }),
                Operator::Filter {
                    input,
                    field,
                    equals,
                } => transform(&all, input, |row| row)
                    .into_iter()
                    .filter(|d| d.value.get(field) == Some(equals))
                    .collect(),
                Operator::GroupCount { input, by } => group_delta(
                    &all,
                    &staged.arrangements,
                    staged.group_counts.get_mut(&name).unwrap(),
                    input,
                    by,
                )?,
                Operator::Join {
                    left,
                    right,
                    left_key,
                    right_key,
                } => join_delta(&all, &staged.arrangements, left, right, left_key, right_key)?,
                Operator::Source { .. } => unreachable!(),
            };
            let delta = consolidate(delta)?;
            let mut next_arrangement = staged.arrangements[&name].clone();
            apply_arrangement(&mut next_arrangement, &delta)?;
            staged.arrangements.insert(name.clone(), next_arrangement);
            all.insert(name, delta);
        }
        let emitted = all.values().try_fold(0usize, |sum, d| {
            sum.checked_add(d.len())
                .ok_or_else(|| EngineError::Overflow("update count".into()))
        })?;
        if emitted > staged.max_updates {
            return Err(EngineError::Limit(format!(
                "step emits {emitted} updates, limit is {}",
                staged.max_updates
            )));
        }
        for (source, deltas) in source_deltas {
            let mut next_arrangement = staged.arrangements[&source].clone();
            apply_arrangement(&mut next_arrangement, &deltas)?;
            staged.arrangements.insert(source, next_arrangement);
        }
        staged.step = staged
            .step
            .checked_add(1)
            .ok_or_else(|| EngineError::Overflow("step counter".into()))?;
        let views = staged
            .arrangements
            .iter()
            .filter(|(name, _)| !matches!(staged.ops[*name], Operator::Source { .. }))
            .map(|(name, rows)| {
                (
                    name.clone(),
                    rows.values()
                        .map(|(row, weight)| WeightedRow {
                            row: row.clone(),
                            weight: *weight,
                        })
                        .collect(),
                )
            })
            .collect();
        *self = staged;
        Ok(Snapshot {
            step: self.step,
            views,
            emitted,
        })
    }
    pub fn full_recompute(&self, name: &str) -> Result<Vec<WeightedRow>, EngineError> {
        self.require(name)?;
        let rows = self.materialize(name)?;
        consolidate(rows.into_iter().map(|row| {
            let key = serde_json::to_string(&row).unwrap();
            Diff {
                key,
                value: row,
                weight: 1,
            }
        }))
        .map(|rows| {
            rows.into_iter()
                .map(|d| WeightedRow {
                    row: d.value,
                    weight: d.weight,
                })
                .collect()
        })
    }
    fn materialize(&self, name: &str) -> Result<Vec<Row>, EngineError> {
        let op = self
            .ops
            .get(name)
            .ok_or_else(|| EngineError::Unknown(name.into()))?;
        Ok(match op {
            Operator::Source { .. } => self.sources[name]
                .values()
                .flat_map(|(row, n)| {
                    usize::try_from(*n)
                        .ok()
                        .into_iter()
                        .flat_map(move |count| std::iter::repeat_n(row.clone(), count))
                })
                .collect(),
            Operator::Map {
                input,
                field,
                as_field,
            } => self
                .materialize(input)?
                .into_iter()
                .map(|mut row| {
                    if let Some(value) = row.get(field).cloned() {
                        row.insert(as_field.clone(), value);
                    }
                    row
                })
                .collect(),
            Operator::Filter {
                input,
                field,
                equals,
            } => self
                .materialize(input)?
                .into_iter()
                .filter(|row| row.get(field) == Some(equals))
                .collect(),
            Operator::GroupCount { input, by } => {
                let mut counts = BTreeMap::<String, (Row, i64)>::new();
                for row in self.materialize(input)? {
                    let key = project(&row, by);
                    let id = serde_json::to_string(&key).unwrap();
                    let entry = counts.entry(id).or_insert((key, 0));
                    entry.1 = entry
                        .1
                        .checked_add(1)
                        .ok_or_else(|| EngineError::Overflow("reference group count".into()))?;
                }
                counts
                    .into_values()
                    .map(|(mut row, count)| {
                        row.insert("count".into(), Value::from(count));
                        row
                    })
                    .collect()
            }
            Operator::Join {
                left,
                right,
                left_key,
                right_key,
            } => {
                let right_rows = self.materialize(right)?;
                let mut output = Vec::new();
                for l in self.materialize(left)? {
                    for r in &right_rows {
                        if l.get(left_key) == r.get(right_key) {
                            output.push(join_row(&l, r));
                        }
                    }
                }
                output
            }
        })
    }
}
fn transform(
    all: &BTreeMap<String, Vec<Diff<String, Row>>>,
    input: &str,
    f: impl Fn(Row) -> Row,
) -> Vec<Diff<String, Row>> {
    all.get(input)
        .into_iter()
        .flatten()
        .map(|d| {
            let value = f(d.value.clone());
            Diff {
                key: serde_json::to_string(&value).unwrap(),
                value,
                weight: d.weight,
            }
        })
        .collect()
}
fn project(row: &Row, fields: &[String]) -> Row {
    fields
        .iter()
        .filter_map(|f| row.get(f).map(|v| (f.clone(), v.clone())))
        .collect()
}
fn group_delta(
    all: &BTreeMap<String, Vec<Diff<String, Row>>>,
    arrangements: &BTreeMap<String, BTreeMap<String, (Row, i64)>>,
    counts: &mut BTreeMap<String, (Row, i64)>,
    input: &str,
    by: &[String],
) -> Result<Vec<Diff<String, Row>>, EngineError> {
    let mut changes = BTreeMap::<String, (Row, i64)>::new();
    for d in all.get(input).into_iter().flatten() {
        let key = project(&d.value, by);
        let id = serde_json::to_string(&key).unwrap();
        let entry = changes.entry(id).or_insert((key, 0));
        entry.1 = entry
            .1
            .checked_add(d.weight)
            .ok_or_else(|| EngineError::Overflow("group count delta".into()))?;
    }

    let mut output = Vec::new();
    for (id, (key, delta)) in changes {
        let old = counts.get(&id).map_or(0, |(_, count)| *count);
        let next = old
            .checked_add(delta)
            .ok_or_else(|| EngineError::Overflow("group count".into()))?;
        if next < 0 {
            return Err(EngineError::Invalid("group count underflow".into()));
        }
        let mut old_row = key.clone();
        old_row.insert("count".into(), Value::from(old));
        let mut new_row = key;
        new_row.insert("count".into(), Value::from(next));
        if old > 0 {
            output.push(Diff {
                key: serde_json::to_string(&old_row).unwrap(),
                value: old_row,
                weight: -1,
            });
        }
        if next > 0 {
            output.push(Diff {
                key: serde_json::to_string(&new_row).unwrap(),
                value: new_row.clone(),
                weight: 1,
            });
        }
        if next == 0 {
            counts.remove(&id);
        } else {
            counts.insert(id, (project(&new_row, by), next));
        }
    }
    let _ = arrangements;
    consolidate(output)
}
fn join_delta(
    all: &BTreeMap<String, Vec<Diff<String, Row>>>,
    arrangements: &BTreeMap<String, BTreeMap<String, (Row, i64)>>,
    left: &str,
    right: &str,
    left_key: &str,
    right_key: &str,
) -> Result<Vec<Diff<String, Row>>, EngineError> {
    let left_old = arrangement_diffs(left, arrangements);
    let right_old = arrangement_diffs(right, arrangements);
    let dl = all.get(left).cloned().unwrap_or_default();
    let dr = all.get(right).cloned().unwrap_or_default();

    let mut right_now = right_old.clone();
    right_now.extend(dr.clone());
    let right_now = consolidate(right_now)?;
    let mut out = Vec::new();
    for d in &dl {
        for r in &right_now {
            if d.value.get(left_key) == r.value.get(right_key) {
                let value = join_row(&d.value, &r.value);
                out.push(Diff {
                    key: serde_json::to_string(&value).unwrap(),
                    value,
                    weight: d
                        .weight
                        .checked_mul(r.weight)
                        .ok_or_else(|| EngineError::Overflow("join weight".into()))?,
                });
            }
        }
    }
    for d in &dr {
        for l in &left_old {
            if d.value.get(right_key) == l.value.get(left_key) {
                let value = join_row(&l.value, &d.value);
                out.push(Diff {
                    key: serde_json::to_string(&value).unwrap(),
                    value,
                    weight: d
                        .weight
                        .checked_mul(l.weight)
                        .ok_or_else(|| EngineError::Overflow("join weight".into()))?,
                });
            }
        }
    }
    Ok(out)
}
fn arrangement_diffs(
    name: &str,
    arrangements: &BTreeMap<String, BTreeMap<String, (Row, i64)>>,
) -> Vec<Diff<String, Row>> {
    arrangements
        .get(name)
        .into_iter()
        .flat_map(|rows| {
            rows.iter().map(|(key, (value, weight))| Diff {
                key: key.clone(),
                value: value.clone(),
                weight: *weight,
            })
        })
        .collect()
}
fn apply_arrangement(
    arrangement: &mut BTreeMap<String, (Row, i64)>,
    deltas: &[Diff<String, Row>],
) -> Result<(), EngineError> {
    for delta in deltas {
        let old = arrangement.get(&delta.key).map_or(0, |(_, weight)| *weight);
        let next = old
            .checked_add(delta.weight)
            .ok_or_else(|| EngineError::Overflow("arrangement multiplicity".into()))?;
        if next < 0 {
            return Err(EngineError::Invalid(
                "operator output multiplicity underflow".into(),
            ));
        }
        if next == 0 {
            arrangement.remove(&delta.key);
        } else {
            arrangement.insert(delta.key.clone(), (delta.value.clone(), next));
        }
    }
    Ok(())
}
fn join_row(left: &Row, right: &Row) -> Row {
    left.iter()
        .map(|(k, v)| (format!("left.{k}"), v.clone()))
        .chain(right.iter().map(|(k, v)| (format!("right.{k}"), v.clone())))
        .collect()
}
fn identity(row: &Row, fields: &[String]) -> Result<String, EngineError> {
    if fields.is_empty() {
        return Ok(serde_json::to_string(row).unwrap());
    }
    let mut key = Row::new();
    for field in fields {
        key.insert(
            field.clone(),
            row.get(field)
                .cloned()
                .ok_or_else(|| EngineError::Invalid(format!("missing key field {field}")))?,
        );
    }
    Ok(serde_json::to_string(&key).unwrap())
}

pub fn events_from_jsonl(input: &str) -> Result<Vec<Event>, EngineError> {
    input
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).map_err(|e| EngineError::Invalid(e.to_string())))
        .collect()
}
pub fn validate_acyclic(ops: &BTreeMap<String, String>) -> Result<(), EngineError> {
    let mut seen = BTreeSet::new();
    for (name, input) in ops {
        if name == input || !seen.contains(input) {
            return Err(EngineError::Invalid(
                "operators must be declared in acyclic topological order".into(),
            ));
        }
        seen.insert(name.clone());
    }
    Ok(())
}
