use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub enum FilterValue {
    Number(f64),
    String(String),
    Bool(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Filter {
    pub column: String,
    pub op: String,
    pub value: FilterValue,
}

#[derive(Clone, Debug, PartialEq)]
pub struct JoinPredicate {
    pub left: String,
    pub right: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableRef {
    pub name: String,
    pub alias: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub tables: Vec<TableRef>,
    pub joins: Vec<JoinPredicate>,
    pub filters: Vec<Filter>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParseError(pub String);
impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ParseError {}

fn ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}
fn split_and(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut quote = false;
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\'' {
            quote = !quote;
        }
        if !quote
            && i + 3 <= b.len()
            && b[i..i + 3].eq_ignore_ascii_case(b"and")
            && (i == 0 || b[i - 1].is_ascii_whitespace())
            && (i + 3 == b.len() || b[i + 3].is_ascii_whitespace())
        {
            out.push(s[start..i].trim().to_owned());
            start = i + 3;
            i += 3;
            continue;
        }
        i += 1;
    }
    out.push(s[start..].trim().to_owned());
    out
}
pub fn parse_sql(sql: &str) -> Result<Query, ParseError> {
    let sql = sql.trim().trim_end_matches(';').trim();
    let lower = sql.to_ascii_lowercase();
    if !lower.starts_with("select ") {
        return Err(ParseError("query must start with SELECT".into()));
    }
    let from_at = lower
        .find(" from ")
        .ok_or_else(|| ParseError("missing FROM".into()))?;
    let from_part = &sql[from_at + 6..];
    let from_lower = from_part.to_ascii_lowercase();
    let where_at = from_lower.find(" where ");
    let (from, where_part) = where_at
        .map(|i| (&from_part[..i], Some(&from_part[i + 7..])))
        .unwrap_or((from_part, None));
    let mut tables = Vec::new();
    let mut joins = Vec::new();
    let tokens: Vec<&str> = from.split_whitespace().collect();
    let mut i = 0;
    while i < tokens.len() {
        if i > 0 {
            if !tokens[i].eq_ignore_ascii_case("join") {
                return Err(ParseError("expected JOIN".into()));
            }
            i += 1;
        }
        let name = tokens
            .get(i)
            .ok_or_else(|| ParseError("missing table name".into()))?;
        if !ident(name) || name.contains('.') {
            return Err(ParseError("table names must be simple identifiers".into()));
        }
        i += 1;
        let alias = if tokens.get(i).is_some_and(|t| t.eq_ignore_ascii_case("as")) {
            i += 1;
            let a = *tokens
                .get(i)
                .ok_or_else(|| ParseError("missing alias".into()))?;
            i += 1;
            a
        } else if tokens
            .get(i)
            .is_some_and(|t| !t.eq_ignore_ascii_case("on") && !t.eq_ignore_ascii_case("join"))
        {
            let a = tokens[i];
            i += 1;
            a
        } else {
            name
        };
        if !ident(alias)
            || alias.contains('.')
            || tables
                .iter()
                .any(|t: &TableRef| t.alias.eq_ignore_ascii_case(alias))
        {
            return Err(ParseError("invalid or duplicate table alias".into()));
        }
        tables.push(TableRef {
            name: (*name).into(),
            alias: alias.into(),
        });
        if i < tokens.len() && tokens[i].eq_ignore_ascii_case("on") {
            i += 1;
            let start = i;
            while i < tokens.len() && !tokens[i].eq_ignore_ascii_case("join") {
                i += 1;
            }
            let clause = tokens[start..i].join(" ");
            for pred in split_and(&clause) {
                let sides: Vec<&str> = pred.split('=').map(str::trim).collect();
                if sides.len() != 2
                    || !ident(sides[0])
                    || !ident(sides[1])
                    || !sides[0].contains('.')
                    || !sides[1].contains('.')
                {
                    return Err(ParseError(
                        "JOIN ON supports qualified column equality predicates".into(),
                    ));
                }
                joins.push(JoinPredicate {
                    left: sides[0].into(),
                    right: sides[1].into(),
                });
            }
        }
    }
    if tables.is_empty() {
        return Err(ParseError("query needs at least one table".into()));
    }
    let mut filters = Vec::new();
    if let Some(part) = where_part {
        for cond in split_and(part) {
            let mut found = None;
            for op in ["<=", ">=", "!=", "=", "<", ">"] {
                if let Some(pos) = cond.find(op) {
                    found = Some((pos, op));
                    break;
                }
            }
            let (pos, op) =
                found.ok_or_else(|| ParseError(format!("unsupported filter {cond}")))?;
            let col = cond[..pos].trim();
            let raw = cond[pos + op.len()..].trim();
            if !ident(col) || !col.contains('.') {
                return Err(ParseError("filters require qualified columns".into()));
            }
            let value = if raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2 {
                FilterValue::String(raw[1..raw.len() - 1].replace("''", "'"))
            } else if raw.eq_ignore_ascii_case("true") || raw.eq_ignore_ascii_case("false") {
                FilterValue::Bool(raw.eq_ignore_ascii_case("true"))
            } else {
                FilterValue::Number(
                    raw.parse()
                        .map_err(|_| ParseError(format!("invalid filter value {raw}")))?,
                )
            };
            filters.push(Filter {
                column: col.into(),
                op: op.into(),
                value,
            });
        }
    }
    let aliases: Vec<String> = tables
        .iter()
        .map(|t| t.alias.to_ascii_lowercase())
        .collect();
    for j in &joins {
        for c in [&j.left, &j.right] {
            if !aliases.contains(&c.split('.').next().unwrap().to_ascii_lowercase()) {
                return Err(ParseError(format!("unknown alias in join column {c}")));
            }
        }
    }
    for f in &filters {
        if !aliases.contains(&f.column.split('.').next().unwrap().to_ascii_lowercase()) {
            return Err(ParseError(format!("unknown alias in filter {}", f.column)));
        }
    }
    Ok(Query {
        tables,
        joins,
        filters,
    })
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinAlgorithm {
    Hash,
    NestedLoop,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TableStats {
    pub rows: f64,
    #[serde(default = "default_filter")]
    pub default_filter_selectivity: f64,
    #[serde(default)]
    pub filter_selectivities: BTreeMap<String, f64>,
}
fn default_filter() -> f64 {
    0.1
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CostConfig {
    #[serde(default = "default_hash")]
    pub hash_cpu_per_row: f64,
    #[serde(default = "default_build")]
    pub hash_build_per_row: f64,
    #[serde(default = "default_nl")]
    pub nested_loop_pair_cost: f64,
    #[serde(default = "default_start")]
    pub startup_cost: f64,
}
fn default_hash() -> f64 {
    1.0
}
fn default_build() -> f64 {
    0.5
}
fn default_nl() -> f64 {
    1.0
}
fn default_start() -> f64 {
    0.0
}
impl Default for CostConfig {
    fn default() -> Self {
        Self {
            hash_cpu_per_row: 1.0,
            hash_build_per_row: 0.5,
            nested_loop_pair_cost: 1.0,
            startup_cost: 0.0,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchConfig {
    #[serde(default = "default_budget")]
    pub max_states: usize,
    #[serde(default = "default_algorithm")]
    pub algorithm: JoinAlgorithm,
    #[serde(default)]
    pub cost: CostConfig,
}
fn default_budget() -> usize {
    100_000
}
fn default_algorithm() -> JoinAlgorithm {
    JoinAlgorithm::Hash
}
impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            max_states: 100_000,
            algorithm: JoinAlgorithm::Hash,
            cost: CostConfig::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PlanNode {
    pub relation: String,
    pub rows: f64,
    pub cumulative_cost: f64,
    pub operator_cost: f64,
    pub explanation: String,
    pub children: Vec<PlanNode>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub root: PlanNode,
    pub states_explored: usize,
    pub truncated: bool,
    pub total_cost: f64,
    pub estimated_rows: f64,
}

#[derive(Clone)]
struct State {
    rows: f64,
    cost: f64,
    node: PlanNode,
}
fn mask_aliases(mask: usize, q: &Query) -> String {
    q.tables
        .iter()
        .enumerate()
        .filter(|(i, _)| mask & (1 << i) != 0)
        .map(|(_, t)| t.alias.as_str())
        .collect::<Vec<_>>()
        .join(",")
}
fn selectivity(q: &Query, mask: usize, stats: &BTreeMap<String, TableStats>) -> f64 {
    let mut sel = 1.0;
    for f in &q.filters {
        let a = f.column.split('.').next().unwrap().to_ascii_lowercase();
        if let Some((i, t)) = q
            .tables
            .iter()
            .enumerate()
            .find(|(_, t)| t.alias.eq_ignore_ascii_case(&a))
        {
            if mask & (1 << i) != 0 {
                let ts = stats.get(&t.alias).or_else(|| stats.get(&t.name));
                let key = format!("{}{}", f.column, f.op);
                sel *= ts
                    .map(|s| {
                        s.filter_selectivities
                            .get(&key)
                            .or_else(|| s.filter_selectivities.get(&f.column))
                            .copied()
                            .unwrap_or(s.default_filter_selectivity)
                    })
                    .unwrap_or(0.1);
            }
        }
    }
    sel
}
fn join_sel(q: &Query, left: usize, right: usize) -> f64 {
    let aliases = |mask| {
        q.tables
            .iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(_, t)| t.alias.to_ascii_lowercase())
            .collect::<Vec<_>>()
    };
    let la = aliases(left);
    let ra = aliases(right);
    let crossing = q
        .joins
        .iter()
        .filter(|j| {
            let a = j.left.split('.').next().unwrap().to_ascii_lowercase();
            let b = j.right.split('.').next().unwrap().to_ascii_lowercase();
            (la.contains(&a) && ra.contains(&b)) || (la.contains(&b) && ra.contains(&a))
        })
        .count();
    0.1_f64.powi(crossing as i32)
}
pub fn optimize(
    q: &Query,
    stats: &BTreeMap<String, TableStats>,
    cfg: &SearchConfig,
) -> Result<Plan, String> {
    if q.tables.len() > 20 {
        return Err("at most 20 tables are supported".into());
    }
    if cfg.max_states == 0 {
        return Err("max_states must be greater than zero".into());
    }
    if stats.is_empty() {
        return Err("table statistics are required".into());
    }
    let costs = [
        cfg.cost.hash_cpu_per_row,
        cfg.cost.hash_build_per_row,
        cfg.cost.nested_loop_pair_cost,
        cfg.cost.startup_cost,
    ];
    if costs.iter().any(|value| !value.is_finite() || *value < 0.0) {
        return Err("cost coefficients must be finite and nonnegative".into());
    }
    for table in &q.tables {
        let table_stats = stats
            .get(&table.alias)
            .or_else(|| stats.get(&table.name))
            .ok_or_else(|| format!("missing statistics for {}", table.alias))?;
        if !table_stats.rows.is_finite() || table_stats.rows < 0.0 {
            return Err(format!("invalid row count for {}", table.alias));
        }
        if !table_stats.default_filter_selectivity.is_finite()
            || !(0.0..=1.0).contains(&table_stats.default_filter_selectivity)
            || table_stats
                .filter_selectivities
                .values()
                .any(|value| !value.is_finite() || !(0.0..=1.0).contains(value))
        {
            return Err(format!("invalid filter selectivity for {}", table.alias));
        }
    }
    let n = q.tables.len();
    let full = (1usize << n) - 1;
    let mut dp: BTreeMap<usize, State> = BTreeMap::new();
    let mut explored = 0;
    let mut truncated = false;
    for (i, t) in q.tables.iter().enumerate() {
        if explored >= cfg.max_states {
            truncated = true;
            break;
        }
        explored += 1;
        let s = stats.get(&t.alias).or_else(|| stats.get(&t.name)).unwrap();
        let rows = s.rows * selectivity(q, 1 << i, stats);
        let cost = cfg.cost.startup_cost + rows * cfg.cost.hash_cpu_per_row;
        dp.insert(
            1 << i,
            State {
                rows,
                cost,
                node: PlanNode {
                    relation: t.alias.clone(),
                    rows,
                    cumulative_cost: cost,
                    operator_cost: cost,
                    explanation: format!("scan {} ({} rows) and apply filters", t.alias, s.rows),
                    children: vec![],
                },
            },
        );
    }
    for size in 2..=n {
        let masks: Vec<usize> = (1..=full)
            .filter(|m| m.count_ones() as usize == size)
            .collect();
        for mask in masks {
            if explored >= cfg.max_states {
                truncated = true;
                break;
            }
            let mut best: Option<State> = None;
            let mut left = (mask - 1) & mask;
            while left > 0 {
                let right = mask ^ left;
                if right > 0 && left < right {
                    if let (Some(a), Some(b)) = (dp.get(&left), dp.get(&right)) {
                        let out_rows = a.rows * b.rows * join_sel(q, left, right);
                        let op = match cfg.algorithm {
                            JoinAlgorithm::Hash => {
                                (a.rows + b.rows) * cfg.cost.hash_cpu_per_row
                                    + b.rows * cfg.cost.hash_build_per_row
                            }
                            JoinAlgorithm::NestedLoop => {
                                a.rows * b.rows * cfg.cost.nested_loop_pair_cost
                            }
                        };
                        let cost = a.cost + b.cost + cfg.cost.startup_cost + op;
                        let relation =
                            format!("({} ⋈ {})", mask_aliases(left, q), mask_aliases(right, q));
                        let node=PlanNode{relation,rows:out_rows,cumulative_cost:cost,operator_cost:op,explanation:match cfg.algorithm {JoinAlgorithm::Hash=>format!("hash join: scan both inputs at {} rows and build hash table on right input ({} rows)",a.rows,b.rows),JoinAlgorithm::NestedLoop=>format!("nested loop: {} × {} input row pairs",a.rows,b.rows)},children:vec![a.node.clone(),b.node.clone()]};
                        if best.as_ref().is_none_or(|current| cost < current.cost) {
                            best = Some(State {
                                rows: out_rows,
                                cost,
                                node,
                            });
                        }
                    }
                }
                left = (left - 1) & mask;
            }
            if let Some(state) = best {
                dp.insert(mask, state);
            } else {
                return Err("search budget exhausted before a complete plan was found".into());
            }
        }
        if truncated {
            break;
        }
    }
    if truncated && !dp.contains_key(&full) {
        let mut mask = 0usize;
        let mut state: Option<State> = None;
        for (i, t) in q.tables.iter().enumerate() {
            if mask & (1 << i) != 0 {
                continue;
            }
            let bit = 1 << i;
            let base = dp
                .get(&bit)
                .cloned()
                .or_else(|| {
                    let s = stats.get(&t.alias).or_else(|| stats.get(&t.name))?;
                    let rows = s.rows * selectivity(q, bit, stats);
                    let cost = cfg.cost.startup_cost + rows * cfg.cost.hash_cpu_per_row;
                    Some(State {
                        rows,
                        cost,
                        node: PlanNode {
                            relation: t.alias.clone(),
                            rows,
                            cumulative_cost: cost,
                            operator_cost: cost,
                            explanation: format!(
                                "scan {} ({} rows) and apply filters",
                                t.alias, s.rows
                            ),
                            children: vec![],
                        },
                    })
                })
                .ok_or_else(|| format!("missing statistics for {}", t.alias))?;
            state = Some(if let Some(current) = state {
                let rows = current.rows * base.rows * join_sel(q, mask, bit);
                let op = match cfg.algorithm {
                    JoinAlgorithm::Hash => {
                        (current.rows + base.rows) * cfg.cost.hash_cpu_per_row
                            + base.rows * cfg.cost.hash_build_per_row
                    }
                    JoinAlgorithm::NestedLoop => {
                        current.rows * base.rows * cfg.cost.nested_loop_pair_cost
                    }
                };
                let cost = current.cost + base.cost + cfg.cost.startup_cost + op;
                State {
                    rows,
                    cost,
                    node: PlanNode {
                        relation: format!("({} ⋈ {})", mask_aliases(mask, q), t.alias),
                        rows,
                        cumulative_cost: cost,
                        operator_cost: op,
                        explanation: format!(
                            "bounded fallback {:?} join for {} and {} rows",
                            cfg.algorithm, current.rows, base.rows
                        ),
                        children: vec![current.node, base.node],
                    },
                }
            } else {
                base
            });
            mask |= bit;
        }
        let fallback = state.ok_or_else(|| "query has no tables".to_string())?;
        return Ok(Plan {
            root: fallback.node,
            states_explored: explored,
            truncated: true,
            total_cost: fallback.cost,
            estimated_rows: fallback.rows,
        });
    }
    let state = dp
        .get(&full)
        .ok_or_else(|| "search budget exhausted before a complete plan was found".to_string())?;
    Ok(Plan {
        root: state.node.clone(),
        states_explored: explored,
        truncated,
        total_cost: state.cost,
        estimated_rows: state.rows,
    })
}

impl Default for TableStats {
    fn default() -> Self {
        Self {
            rows: 0.0,
            default_filter_selectivity: 0.1,
            filter_selectivities: BTreeMap::new(),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_aliases_joins_and_filters() {
        let q=parse_sql("SELECT * FROM users u JOIN orders o ON u.id = o.user_id WHERE o.total > 10 AND u.active = true").unwrap();
        assert_eq!(q.tables.len(), 2);
        assert_eq!(q.joins.len(), 1);
        assert_eq!(q.filters.len(), 2);
    }
    #[test]
    fn plan_is_deterministic_and_budget_is_bounded() {
        let q =
            parse_sql("SELECT * FROM a JOIN b ON a.id = b.a_id JOIN c ON b.id = c.b_id").unwrap();
        let stats = [
            (
                "a".into(),
                TableStats {
                    rows: 1000.0,
                    ..Default::default()
                },
            ),
            (
                "b".into(),
                TableStats {
                    rows: 10.0,
                    ..Default::default()
                },
            ),
            (
                "c".into(),
                TableStats {
                    rows: 100.0,
                    ..Default::default()
                },
            ),
        ]
        .into_iter()
        .collect();
        let mut cfg = SearchConfig::default();
        let p = optimize(&q, &stats, &cfg).unwrap();
        assert_eq!(p.total_cost, optimize(&q, &stats, &cfg).unwrap().total_cost);
        cfg.max_states = 3;
        let limited = optimize(&q, &stats, &cfg).unwrap();
        assert!(limited.truncated);
        assert!(limited.states_explored <= 3);
        assert_eq!(limited.root.children.len(), 2);
    }
}
