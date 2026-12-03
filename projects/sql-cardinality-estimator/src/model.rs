use crate::Bucket;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Catalog statistics use row counts, non-null distinct counts, null fractions,
/// and optional cumulative numeric histograms. Histogram fractions are relative
/// to non-null values.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub tables: BTreeMap<String, TableStats>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TableStats {
    pub rows: f64,
    #[serde(default)]
    pub columns: BTreeMap<String, ColumnStats>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnStats {
    /// Number of distinct non-null values.
    pub distinct: f64,
    #[serde(default)]
    pub null_fraction: f64,
    #[serde(default)]
    pub histogram: Vec<Bucket>,
}

/// A typed, composable logical plan. Column references are qualified as
/// `alias.column`; a scan's alias defaults to its table name.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operator", rename_all = "snake_case", deny_unknown_fields)]
pub enum LogicalPlan {
    Scan {
        id: String,
        table: String,
        #[serde(default)]
        alias: Option<String>,
    },
    Filter {
        id: String,
        input: Box<LogicalPlan>,
        predicate: Predicate,
    },
    Join {
        id: String,
        left: Box<LogicalPlan>,
        right: Box<LogicalPlan>,
        keys: Vec<JoinKey>,
    },
    GroupBy {
        id: String,
        input: Box<LogicalPlan>,
        columns: Vec<String>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JoinKey {
    pub left: String,
    pub right: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "predicate", rename_all = "snake_case", deny_unknown_fields)]
pub enum Predicate {
    Eq {
        column: String,
        value: Scalar,
    },
    Range {
        column: String,
        #[serde(default)]
        lower: Option<f64>,
        #[serde(default)]
        upper: Option<f64>,
        #[serde(default = "default_true")]
        include_lower: bool,
        #[serde(default)]
        include_upper: bool,
    },
    And {
        terms: Vec<Predicate>,
    },
    IsNull {
        column: String,
        is_null: bool,
    },
}

fn default_true() -> bool {
    true
}

/// JSON scalar literals supported by equality predicates.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Scalar {
    Number(f64),
    String(String),
    Null(Option<()>),
}

#[derive(Clone, Debug, Serialize)]
pub struct Confidence {
    pub score: f64,
    pub level: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct OperatorEstimate {
    pub id: String,
    pub operator: &'static str,
    pub estimated_rows: f64,
    pub confidence: Confidence,
    pub assumptions: Vec<String>,
    pub diagnostics: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlanEstimate {
    pub estimated_rows: f64,
    pub operators: Vec<OperatorEstimate>,
}
