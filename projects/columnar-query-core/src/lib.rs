use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DataType {
    Bool,
    I64,
    F64,
    Utf8,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", content = "values", rename_all = "snake_case")]
pub enum Values {
    Bool(Vec<bool>),
    I64(Vec<i64>),
    F64(Vec<f64>),
    Utf8(Vec<String>),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Column {
    pub name: String,
    pub values: Values,
    pub validity: Vec<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Batch {
    pub columns: Vec<Column>,
    pub rows: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueryError {
    Invalid(String),
    UnknownColumn(String),
    TypeMismatch(String),
    InvalidExpression(String),
}
impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for QueryError {}

impl Column {
    pub fn new(
        name: impl Into<String>,
        values: Values,
        validity: Vec<bool>,
    ) -> Result<Self, QueryError> {
        let len = values.len();
        if validity.len() != len {
            return Err(QueryError::Invalid(
                "validity bitmap length differs from values".into(),
            ));
        }
        Ok(Self {
            name: name.into(),
            values,
            validity,
        })
    }
    pub fn data_type(&self) -> DataType {
        self.values.data_type()
    }
}
impl Values {
    fn len(&self) -> usize {
        match self {
            Self::Bool(v) => v.len(),
            Self::I64(v) => v.len(),
            Self::F64(v) => v.len(),
            Self::Utf8(v) => v.len(),
        }
    }
    fn data_type(&self) -> DataType {
        match self {
            Self::Bool(_) => DataType::Bool,
            Self::I64(_) => DataType::I64,
            Self::F64(_) => DataType::F64,
            Self::Utf8(_) => DataType::Utf8,
        }
    }
}
impl Batch {
    pub fn try_new(columns: Vec<Column>) -> Result<Self, QueryError> {
        let rows = columns.first().map_or(0, |c| c.values.len());
        let mut names = std::collections::BTreeSet::new();
        for c in &columns {
            if !names.insert(&c.name) {
                return Err(QueryError::Invalid(format!("duplicate column {}", c.name)));
            }
            if c.values.len() != rows || c.validity.len() != rows {
                return Err(QueryError::Invalid(format!(
                    "column {} has inconsistent length",
                    c.name
                )));
            }
        }
        Ok(Self { columns, rows })
    }
    pub fn column(&self, name: &str) -> Result<&Column, QueryError> {
        self.columns
            .iter()
            .find(|c| c.name == name)
            .ok_or_else(|| QueryError::UnknownColumn(name.into()))
    }
    pub fn project(&self, names: &[String], selection: &[usize]) -> Result<Self, QueryError> {
        let mut columns = Vec::with_capacity(names.len());
        for name in names {
            let source = self.column(name)?;
            let mut validity = Vec::with_capacity(selection.len());
            for &row in selection {
                if row >= self.rows {
                    return Err(QueryError::Invalid("selection index out of bounds".into()));
                }
                validity.push(source.validity[row]);
            }
            let values = match &source.values {
                Values::Bool(v) => Values::Bool(selection.iter().map(|&i| v[i]).collect()),
                Values::I64(v) => Values::I64(selection.iter().map(|&i| v[i]).collect()),
                Values::F64(v) => Values::F64(selection.iter().map(|&i| v[i]).collect()),
                Values::Utf8(v) => Values::Utf8(selection.iter().map(|&i| v[i].clone()).collect()),
            };
            columns.push(Column {
                name: name.clone(),
                values,
                validity,
            });
        }
        Self::try_new(columns)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Expr {
    Compare {
        column: String,
        cmp: Compare,
        value: Scalar,
    },
    IsNull {
        column: String,
    },
    IsNotNull {
        column: String,
    },
    And {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Or {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Not {
        input: Box<Expr>,
    },
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Compare {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum Scalar {
    Bool(bool),
    I64(i64),
    F64(f64),
    Utf8(String),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Predicate {
    pub values: Vec<bool>,
    pub validity: Vec<bool>,
}

pub fn evaluate(batch: &Batch, expr: &Expr) -> Result<Predicate, QueryError> {
    match expr {
        Expr::Compare { column, cmp, value } => {
            let c = batch.column(column)?;
            if c.data_type() != value.data_type() {
                return Err(QueryError::TypeMismatch(column.clone()));
            }
            let mut out = Vec::with_capacity(batch.rows);
            for row in 0..batch.rows {
                out.push(if c.validity[row] {
                    compare(&c.values, row, *cmp, value)?
                } else {
                    false
                });
            }
            Ok(Predicate {
                values: out,
                validity: c.validity.clone(),
            })
        }
        Expr::IsNull { column } | Expr::IsNotNull { column } => {
            let c = batch.column(column)?;
            let invert = matches!(expr, Expr::IsNotNull { .. });
            Ok(Predicate {
                values: c
                    .validity
                    .iter()
                    .map(|v| if invert { *v } else { !*v })
                    .collect(),
                validity: vec![true; batch.rows],
            })
        }
        Expr::And { left, right } => boolean_binary(batch, left, right, true),
        Expr::Or { left, right } => boolean_binary(batch, left, right, false),
        Expr::Not { input } => {
            let p = evaluate(batch, input)?;
            Ok(Predicate {
                values: p.values.iter().map(|v| !v).collect(),
                validity: p.validity,
            })
        }
    }
}
fn boolean_binary(
    batch: &Batch,
    left: &Expr,
    right: &Expr,
    and: bool,
) -> Result<Predicate, QueryError> {
    let a = evaluate(batch, left)?;
    let b = evaluate(batch, right)?;
    let mut values = Vec::with_capacity(batch.rows);
    let mut validity = Vec::with_capacity(batch.rows);
    for i in 0..batch.rows {
        let (v, valid) = if and {
            if (a.validity[i] && !a.values[i]) || (b.validity[i] && !b.values[i]) {
                (false, true)
            } else if a.validity[i] && b.validity[i] {
                (true, true)
            } else {
                (false, false)
            }
        } else if (a.validity[i] && a.values[i]) || (b.validity[i] && b.values[i]) {
            (true, true)
        } else if a.validity[i] && b.validity[i] {
            (false, true)
        } else {
            (false, false)
        };
        values.push(v);
        validity.push(valid);
    }
    Ok(Predicate { values, validity })
}
fn compare(values: &Values, row: usize, cmp: Compare, scalar: &Scalar) -> Result<bool, QueryError> {
    let ordering = match (values, scalar) {
        (Values::Bool(v), Scalar::Bool(x)) => v[row].cmp(x),
        (Values::I64(v), Scalar::I64(x)) => v[row].cmp(x),
        (Values::F64(v), Scalar::F64(x)) => {
            v[row].partial_cmp(x).unwrap_or(std::cmp::Ordering::Equal)
        }
        (Values::Utf8(v), Scalar::Utf8(x)) => v[row].cmp(x),
        _ => return Err(QueryError::TypeMismatch("comparison".into())),
    };
    Ok(match cmp {
        Compare::Eq => ordering.is_eq(),
        Compare::Ne => !ordering.is_eq(),
        Compare::Lt => ordering.is_lt(),
        Compare::Le => !ordering.is_gt(),
        Compare::Gt => ordering.is_gt(),
        Compare::Ge => !ordering.is_lt(),
    })
}
impl Scalar {
    fn data_type(&self) -> DataType {
        match self {
            Self::Bool(_) => DataType::Bool,
            Self::I64(_) => DataType::I64,
            Self::F64(_) => DataType::F64,
            Self::Utf8(_) => DataType::Utf8,
        }
    }
}

pub fn selection(predicate: &Predicate) -> Vec<usize> {
    predicate
        .values
        .iter()
        .zip(&predicate.validity)
        .enumerate()
        .filter_map(|(i, (v, valid))| (*valid && *v).then_some(i))
        .collect()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Query {
    pub batch_size: usize,
    pub columns: Vec<String>,
    pub filter: Expr,
    pub data: BTreeMap<String, Values>,
    #[serde(default)]
    pub validity: BTreeMap<String, Vec<bool>>,
}
#[derive(Clone, Debug, Serialize)]
pub struct QueryReport {
    pub rows_scanned: usize,
    pub rows_selected: usize,
    pub batch_size: usize,
    pub scan_ns: u128,
    pub filter_ns: u128,
    pub projection_ns: u128,
    pub rows: Vec<BTreeMap<String, serde_json::Value>>,
}
pub fn run_query(query: Query) -> Result<QueryReport, QueryError> {
    if query.batch_size == 0 {
        return Err(QueryError::Invalid("batch_size must be positive".into()));
    }
    let row_count = query.data.values().next().map_or(0, Values::len);
    if query.data.values().any(|v| v.len() != row_count) {
        return Err(QueryError::Invalid(
            "input columns have inconsistent lengths".into(),
        ));
    }
    let mut columns = Vec::with_capacity(query.data.len());
    for (name, values) in query.data {
        let validity = query
            .validity
            .get(&name)
            .cloned()
            .unwrap_or_else(|| vec![true; row_count]);
        columns.push(Column::new(name, values, validity)?);
    }
    let batch = Batch::try_new(columns)?;
    let mut report = QueryReport {
        rows_scanned: row_count,
        rows_selected: 0,
        batch_size: query.batch_size,
        scan_ns: 0,
        filter_ns: 0,
        projection_ns: 0,
        rows: Vec::new(),
    };
    for start in (0..row_count).step_by(query.batch_size) {
        let end = (start + query.batch_size).min(row_count);
        let scan_start = Instant::now();
        let slice = slice_batch(&batch, start, end)?;
        report.scan_ns += nanos(scan_start.elapsed());
        let filter_start = Instant::now();
        let selected = selection(&evaluate(&slice, &query.filter)?);
        report.filter_ns += nanos(filter_start.elapsed());
        let projection_start = Instant::now();
        let projected = slice.project(&query.columns, &selected)?;
        report.projection_ns += nanos(projection_start.elapsed());
        report.rows_selected += projected.rows;
        for row in 0..projected.rows {
            let mut obj = BTreeMap::new();
            for c in &projected.columns {
                obj.insert(
                    c.name.clone(),
                    if !c.validity[row] {
                        serde_json::Value::Null
                    } else {
                        value_json(&c.values, row)
                    },
                );
            }
            report.rows.push(obj);
        }
    }
    Ok(report)
}
fn nanos(d: Duration) -> u128 {
    d.as_nanos()
}
fn slice_batch(batch: &Batch, start: usize, end: usize) -> Result<Batch, QueryError> {
    let indices: Vec<usize> = (start..end).collect();
    let names: Vec<String> = batch.columns.iter().map(|c| c.name.clone()).collect();
    batch.project(&names, &indices)
}
fn value_json(values: &Values, row: usize) -> serde_json::Value {
    match values {
        Values::Bool(v) => v[row].into(),
        Values::I64(v) => v[row].into(),
        Values::F64(v) => serde_json::Number::from_f64(v[row])
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        Values::Utf8(v) => v[row].clone().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn batch() -> Batch {
        Batch::try_new(vec![
            Column::new(
                "x",
                Values::I64(vec![1, 2, 3, 4]),
                vec![true, false, true, true],
            )
            .unwrap(),
            Column::new(
                "keep",
                Values::Bool(vec![true, true, false, true]),
                vec![true; 4],
            )
            .unwrap(),
        ])
        .unwrap()
    }
    #[test]
    fn three_valued_predicates_and_ordered_projection() {
        let b = batch();
        let expr = Expr::And {
            left: Box::new(Expr::Compare {
                column: "x".into(),
                cmp: Compare::Gt,
                value: Scalar::I64(1),
            }),
            right: Box::new(Expr::Compare {
                column: "keep".into(),
                cmp: Compare::Eq,
                value: Scalar::Bool(true),
            }),
        };
        assert_eq!(selection(&evaluate(&b, &expr).unwrap()), vec![3]);
        let p = b.project(&["x".into()], &[3, 0]).unwrap();
        assert_eq!(p.columns[0].values, Values::I64(vec![4, 1]));
        assert_eq!(p.columns[0].validity, vec![true, true]);
    }
    #[test]
    fn validates_shapes_and_null_truth_tables() {
        assert!(Column::new("x", Values::I64(vec![1]), vec![]).is_err());
        let b = batch();
        let expr = Expr::IsNull { column: "x".into() };
        assert_eq!(selection(&evaluate(&b, &expr).unwrap()), vec![1]);
        assert!(Batch::try_new(vec![
            Column::new("a", Values::I64(vec![1]), vec![true]).unwrap(),
            Column::new("a", Values::I64(vec![1]), vec![true]).unwrap()
        ])
        .is_err());
    }
}
