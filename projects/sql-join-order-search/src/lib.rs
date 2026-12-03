use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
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

fn identifier(value: &str) -> bool {
    let mut chars = value.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn qualified_column(value: &str) -> Option<(&str, &str)> {
    let (alias, column) = value.split_once('.')?;
    (identifier(alias) && identifier(column)).then_some((alias, column))
}

fn find_keyword(input: &str, keyword: &str, start: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let word = keyword.as_bytes();
    let mut quoted = false;
    let mut index = start;
    while index + word.len() <= bytes.len() {
        if bytes[index] == b'\'' {
            if quoted && index + 1 < bytes.len() && bytes[index + 1] == b'\'' {
                index += 2;
                continue;
            }
            quoted = !quoted;
            index += 1;
            continue;
        }
        let before_is_boundary = index == 0 || bytes[index - 1].is_ascii_whitespace();
        let after = index + word.len();
        let after_is_boundary = after == bytes.len() || bytes[after].is_ascii_whitespace();
        if !quoted
            && before_is_boundary
            && after_is_boundary
            && bytes[index..after].eq_ignore_ascii_case(word)
        {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn split_and(input: &str) -> Result<Vec<&str>, ParseError> {
    let bytes = input.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut index = 0;
    let mut quoted = false;
    while index < bytes.len() {
        if bytes[index] == b'\'' {
            if quoted && index + 1 < bytes.len() && bytes[index + 1] == b'\'' {
                index += 2;
                continue;
            }
            quoted = !quoted;
            index += 1;
            continue;
        }
        let end = index + 3;
        let is_and = end <= bytes.len()
            && bytes[index..end].eq_ignore_ascii_case(b"and")
            && (index == 0 || bytes[index - 1].is_ascii_whitespace())
            && (end == bytes.len() || bytes[end].is_ascii_whitespace());
        if !quoted && is_and {
            let part = input[start..index].trim();
            if part.is_empty() {
                return Err(ParseError("empty predicate around AND".into()));
            }
            parts.push(part);
            start = end;
            index = end;
        } else {
            index += 1;
        }
    }
    if quoted {
        return Err(ParseError("unterminated string literal".into()));
    }
    let part = input[start..].trim();
    if part.is_empty() {
        return Err(ParseError("empty predicate".into()));
    }
    parts.push(part);
    Ok(parts)
}

fn comparison(input: &str) -> Option<(usize, &str)> {
    let bytes = input.as_bytes();
    let mut index = 0;
    let mut quoted = false;
    while index < bytes.len() {
        if bytes[index] == b'\'' {
            if quoted && index + 1 < bytes.len() && bytes[index + 1] == b'\'' {
                index += 2;
                continue;
            }
            quoted = !quoted;
            index += 1;
            continue;
        }
        if !quoted {
            for op in ["<=", ">=", "!=", "=", "<", ">"] {
                if bytes[index..].starts_with(op.as_bytes()) {
                    return Some((index, op));
                }
            }
        }
        index += 1;
    }
    None
}

fn parse_string_literal(raw: &str) -> Result<String, ParseError> {
    let mut chars = raw.chars();
    if chars.next() != Some('\'') {
        return Err(ParseError(format!("invalid string literal {raw}")));
    }
    let mut value = String::new();
    loop {
        match chars.next() {
            Some('\'') => match chars.next() {
                Some('\'') => value.push('\''),
                None => return Ok(value),
                Some(_) => return Err(ParseError(format!("invalid string literal {raw}"))),
            },
            Some(ch) => value.push(ch),
            None => return Err(ParseError(format!("invalid string literal {raw}"))),
        }
    }
}

fn parse_filter_value(raw: &str) -> Result<FilterValue, ParseError> {
    if raw.starts_with('\'') {
        return parse_string_literal(raw).map(FilterValue::String);
    }
    if raw.eq_ignore_ascii_case("true") || raw.eq_ignore_ascii_case("false") {
        return Ok(FilterValue::Bool(raw.eq_ignore_ascii_case("true")));
    }
    let number: f64 = raw
        .parse()
        .map_err(|_| ParseError(format!("invalid filter value {raw}")))?;
    if !number.is_finite() {
        return Err(ParseError(format!("filter value must be finite: {raw}")));
    }
    Ok(FilterValue::Number(number))
}

fn parse_join_clause(clause: &str) -> Result<Vec<JoinPredicate>, ParseError> {
    let mut joins = Vec::new();
    for predicate in split_and(clause)? {
        let Some((position, op)) = comparison(predicate) else {
            return Err(ParseError(
                "JOIN ON supports qualified column equality predicates".into(),
            ));
        };
        let left = predicate[..position].trim();
        let right = predicate[position + op.len()..].trim();
        let Some((left_alias, _)) = qualified_column(left) else {
            return Err(ParseError(
                "JOIN ON supports qualified column equality predicates".into(),
            ));
        };
        let Some((right_alias, _)) = qualified_column(right) else {
            return Err(ParseError(
                "JOIN ON supports qualified column equality predicates".into(),
            ));
        };
        if op != "=" || left_alias.eq_ignore_ascii_case(right_alias) {
            return Err(ParseError(
                "JOIN ON requires equality between columns from different aliases".into(),
            ));
        }
        joins.push(JoinPredicate {
            left: left.into(),
            right: right.into(),
        });
    }
    Ok(joins)
}

fn parse_table(tokens: &[&str], start: usize) -> Result<(TableRef, usize), ParseError> {
    let name = tokens
        .get(start)
        .ok_or_else(|| ParseError("missing table name".into()))?;
    if !identifier(name) {
        return Err(ParseError("table names must be simple identifiers".into()));
    }
    let mut next = start + 1;
    let alias = if tokens
        .get(next)
        .is_some_and(|token| token.eq_ignore_ascii_case("as"))
    {
        next += 1;
        let alias = *tokens
            .get(next)
            .ok_or_else(|| ParseError("missing alias".into()))?;
        next += 1;
        alias
    } else if tokens.get(next).is_some_and(|token| {
        !token.eq_ignore_ascii_case("on") && !token.eq_ignore_ascii_case("join")
    }) {
        let alias = tokens[next];
        next += 1;
        alias
    } else {
        name
    };
    if !identifier(alias) {
        return Err(ParseError("invalid table alias".into()));
    }
    Ok((
        TableRef {
            name: (*name).into(),
            alias: alias.into(),
        },
        next,
    ))
}

pub fn parse_sql(sql: &str) -> Result<Query, ParseError> {
    let sql = sql.trim().strip_suffix(';').unwrap_or(sql.trim()).trim();
    if !sql
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("select"))
        || !sql.as_bytes().get(6).is_some_and(u8::is_ascii_whitespace)
    {
        return Err(ParseError("query must start with SELECT".into()));
    }
    let from_at = find_keyword(sql, "from", 6).ok_or_else(|| ParseError("missing FROM".into()))?;
    if sql[6..from_at].trim().is_empty() {
        return Err(ParseError("SELECT list cannot be empty".into()));
    }
    let from_start = from_at + "from".len();
    let remainder = &sql[from_start..];
    let where_at = find_keyword(remainder, "where", 0);
    let (from_clause, where_clause) = match where_at {
        Some(position) => (
            remainder[..position].trim(),
            Some(remainder[position + "where".len()..].trim()),
        ),
        None => (remainder.trim(), None),
    };
    if from_clause.is_empty() {
        return Err(ParseError("FROM requires a table".into()));
    }

    let tokens: Vec<&str> = from_clause.split_whitespace().collect();
    let (first, mut next) = parse_table(&tokens, 0)?;
    let mut tables = vec![first];
    let mut joins = Vec::new();
    while next < tokens.len() {
        if !tokens[next].eq_ignore_ascii_case("join") {
            return Err(ParseError("expected JOIN".into()));
        }
        next += 1;
        let (table, after_table) = parse_table(&tokens, next)?;
        next = after_table;
        if tables
            .iter()
            .any(|existing| existing.alias.eq_ignore_ascii_case(&table.alias))
        {
            return Err(ParseError("duplicate table alias".into()));
        }
        tables.push(table);
        if !tokens
            .get(next)
            .is_some_and(|token| token.eq_ignore_ascii_case("on"))
        {
            return Err(ParseError(
                "each JOIN requires an ON equality predicate".into(),
            ));
        }
        next += 1;
        let start = next;
        while next < tokens.len() && !tokens[next].eq_ignore_ascii_case("join") {
            next += 1;
        }
        let clause = tokens[start..next].join(" ");
        joins.extend(parse_join_clause(&clause)?);
    }

    let aliases: Vec<&str> = tables.iter().map(|table| table.alias.as_str()).collect();
    for predicate in &joins {
        for column in [&predicate.left, &predicate.right] {
            let (alias, _) = qualified_column(column)
                .ok_or_else(|| ParseError(format!("invalid join column {column}")))?;
            if !aliases
                .iter()
                .any(|known| known.eq_ignore_ascii_case(alias))
            {
                return Err(ParseError(format!("unknown alias in join column {column}")));
            }
        }
    }

    let mut filters = Vec::new();
    if let Some(clause) = where_clause {
        for condition in split_and(clause)? {
            let Some((position, op)) = comparison(condition) else {
                return Err(ParseError(format!("unsupported filter {condition}")));
            };
            let column = condition[..position].trim();
            if qualified_column(column).is_none() {
                return Err(ParseError("filters require qualified columns".into()));
            }
            let raw_value = condition[position + op.len()..].trim();
            if raw_value.is_empty() {
                return Err(ParseError(format!("missing filter value in {condition}")));
            }
            filters.push(Filter {
                column: column.into(),
                op: op.into(),
                value: parse_filter_value(raw_value)?,
            });
        }
    }
    for filter in &filters {
        let (alias, _) = qualified_column(&filter.column)
            .ok_or_else(|| ParseError(format!("invalid filter column {}", filter.column)))?;
        if !aliases
            .iter()
            .any(|known| known.eq_ignore_ascii_case(alias))
        {
            return Err(ParseError(format!(
                "unknown alias in filter {}",
                filter.column
            )));
        }
    }
    Ok(Query {
        tables,
        joins,
        filters,
    })
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JoinAlgorithm {
    #[default]
    Hash,
    NestedLoop,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TableStats {
    pub rows: f64,
    pub default_filter_selectivity: f64,
    pub filter_selectivities: BTreeMap<String, f64>,
}

fn default_filter_selectivity() -> f64 {
    0.1
}

impl Default for TableStats {
    fn default() -> Self {
        Self {
            rows: 0.0,
            default_filter_selectivity: default_filter_selectivity(),
            filter_selectivities: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CostConfig {
    pub scan_cpu_per_row: f64,
    pub filter_cpu_per_row: f64,
    pub hash_cpu_per_row: f64,
    pub hash_build_per_row: f64,
    pub nested_loop_pair_cost: f64,
    pub startup_cost: f64,
}

impl Default for CostConfig {
    fn default() -> Self {
        Self {
            scan_cpu_per_row: 1.0,
            filter_cpu_per_row: 0.2,
            hash_cpu_per_row: 1.0,
            hash_build_per_row: 0.5,
            nested_loop_pair_cost: 1.0,
            startup_cost: 0.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchConfig {
    /// Maximum number of scan and join-subset states considered by the DP.
    pub max_states: usize,
    /// Maximum number of DP partition candidates evaluated.
    pub max_candidates: usize,
    pub algorithm: JoinAlgorithm,
    pub cost: CostConfig,
    pub default_join_selectivity: f64,
    /// Optional selectivities keyed by `alias.column=alias.column`.
    pub join_selectivities: BTreeMap<String, f64>,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            max_states: 100_000,
            max_candidates: 1_000_000,
            algorithm: JoinAlgorithm::Hash,
            cost: CostConfig::default(),
            default_join_selectivity: 0.1,
            join_selectivities: BTreeMap::new(),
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
    pub candidates_explored: usize,
    pub truncated: bool,
    pub strategy: String,
    pub total_cost: f64,
    pub estimated_rows: f64,
}

#[derive(Clone)]
struct State {
    rows: f64,
    cost: f64,
    node: PlanNode,
}

#[derive(Clone)]
struct PredicateEdge {
    left: usize,
    right: usize,
    selectivity: f64,
}

fn valid_selectivity(value: f64) -> bool {
    value.is_finite() && (0.0..=1.0).contains(&value)
}

fn finite(value: f64, description: &str) -> Result<f64, String> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(format!("{description} overflowed or became non-finite"))
    }
}

fn finite_product(left: f64, right: f64, description: &str) -> Result<f64, String> {
    if left == 0.0 || right == 0.0 {
        return Ok(0.0);
    }
    finite(left * right, description)
}

fn finite_sum(left: f64, right: f64, description: &str) -> Result<f64, String> {
    finite(left + right, description)
}

fn canonical_join_key(left: &str, right: &str) -> String {
    let left = left
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    let right = right
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    if left <= right {
        format!("{left}={right}")
    } else {
        format!("{right}={left}")
    }
}

fn normalized_key(value: &str) -> String {
    value
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_lowercase()
}

fn aliases_and_edges(query: &Query, config: &SearchConfig) -> Result<Vec<PredicateEdge>, String> {
    let mut alias_indices = BTreeMap::new();
    for (index, table) in query.tables.iter().enumerate() {
        if !identifier(&table.name) || !identifier(&table.alias) {
            return Err("table names and aliases must be simple identifiers".into());
        }
        let alias = table.alias.to_ascii_lowercase();
        if alias_indices.insert(alias.clone(), index).is_some() {
            return Err(format!("duplicate table alias: {}", table.alias));
        }
    }

    let mut selectivities = BTreeMap::new();
    for (key, value) in &config.join_selectivities {
        if !valid_selectivity(*value) {
            return Err(format!("invalid join selectivity for {key}"));
        }
        let Some((left, right)) = key.split_once('=') else {
            return Err(format!(
                "join selectivity key must be alias.column=alias.column: {key}"
            ));
        };
        if qualified_column(left.trim()).is_none() || qualified_column(right.trim()).is_none() {
            return Err(format!("invalid join selectivity key: {key}"));
        }
        let normalized = canonical_join_key(left, right);
        if selectivities.insert(normalized, *value).is_some() {
            return Err(format!("duplicate normalized join selectivity key: {key}"));
        }
    }

    let mut edges = Vec::with_capacity(query.joins.len());
    let mut known_keys = BTreeSet::new();
    for predicate in &query.joins {
        let (left_alias, _) = qualified_column(&predicate.left)
            .ok_or_else(|| format!("invalid join column {}", predicate.left))?;
        let (right_alias, _) = qualified_column(&predicate.right)
            .ok_or_else(|| format!("invalid join column {}", predicate.right))?;
        if left_alias.eq_ignore_ascii_case(right_alias) {
            return Err("join predicates must connect different aliases".into());
        }
        let left = alias_indices
            .get(&left_alias.to_ascii_lowercase())
            .copied()
            .ok_or_else(|| format!("unknown alias in join column {}", predicate.left))?;
        let right = alias_indices
            .get(&right_alias.to_ascii_lowercase())
            .copied()
            .ok_or_else(|| format!("unknown alias in join column {}", predicate.right))?;
        let key = canonical_join_key(&predicate.left, &predicate.right);
        known_keys.insert(key.clone());
        let selectivity = selectivities
            .get(&key)
            .copied()
            .unwrap_or(config.default_join_selectivity);
        edges.push(PredicateEdge {
            left,
            right,
            selectivity,
        });
    }
    if let Some(unused) = selectivities.keys().find(|key| !known_keys.contains(*key)) {
        return Err(format!(
            "join selectivity does not match a query predicate: {unused}"
        ));
    }
    Ok(edges)
}

fn table_stats<'a>(
    query: &Query,
    stats: &'a BTreeMap<String, TableStats>,
    index: usize,
) -> Result<&'a TableStats, String> {
    let table = &query.tables[index];
    stats
        .get(&table.alias)
        .or_else(|| stats.get(&table.name))
        .or_else(|| {
            stats
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(&table.alias))
                .map(|(_, value)| value)
        })
        .or_else(|| {
            stats
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(&table.name))
                .map(|(_, value)| value)
        })
        .ok_or_else(|| format!("missing statistics for {}", table.alias))
}

fn filter_selectivity(
    query: &Query,
    table_index: usize,
    stats: &TableStats,
) -> Result<(f64, usize), String> {
    let table = &query.tables[table_index];
    let mut selectivity = 1.0;
    let mut filter_count = 0;
    for filter in &query.filters {
        let (alias, _) = qualified_column(&filter.column)
            .ok_or_else(|| format!("invalid filter column {}", filter.column))?;
        if !alias.eq_ignore_ascii_case(&table.alias) {
            continue;
        }
        filter_count += 1;
        let key = format!("{}{}", filter.column, filter.op);
        let column_key = filter.column.as_str();
        let normalized_predicate = normalized_key(&key);
        let normalized_column = normalized_key(column_key);
        let value = stats
            .filter_selectivities
            .get(&key)
            .or_else(|| {
                stats
                    .filter_selectivities
                    .iter()
                    .find(|(candidate, _)| normalized_key(candidate) == normalized_predicate)
                    .map(|(_, selectivity)| selectivity)
            })
            .or_else(|| stats.filter_selectivities.get(column_key))
            .or_else(|| {
                stats
                    .filter_selectivities
                    .iter()
                    .find(|(candidate, _)| normalized_key(candidate) == normalized_column)
                    .map(|(_, selectivity)| selectivity)
            })
            .copied()
            .unwrap_or(stats.default_filter_selectivity);
        if !valid_selectivity(value) {
            return Err(format!("invalid filter selectivity for {}", filter.column));
        }
        selectivity = finite_product(selectivity, value, "filter selectivity")?;
    }
    Ok((selectivity, filter_count))
}

fn scan_state(
    query: &Query,
    stats: &BTreeMap<String, TableStats>,
    config: &SearchConfig,
    index: usize,
) -> Result<State, String> {
    let table = &query.tables[index];
    let table_stats = table_stats(query, stats, index)?;
    let (selectivity, filter_count) = filter_selectivity(query, index, table_stats)?;
    let rows = finite_product(table_stats.rows, selectivity, "scan row estimate")?;
    let scan_cost = finite_product(table_stats.rows, config.cost.scan_cpu_per_row, "scan cost")?;
    let filter_work = finite_product(table_stats.rows, filter_count as f64, "filter work")?;
    let filter_cost = finite_product(filter_work, config.cost.filter_cpu_per_row, "filter cost")?;
    let operator_cost = finite_sum(
        config.cost.startup_cost,
        finite_sum(scan_cost, filter_cost, "scan operator cost")?,
        "scan operator cost",
    )?;
    let explanation = format!(
        "scan {}: {} raw rows × {} scan cost + {} rows × {} filters × {} filter cost + {} startup = {} operator cost; filters estimate {} rows",
        table.alias,
        table_stats.rows,
        config.cost.scan_cpu_per_row,
        table_stats.rows,
        filter_count,
        config.cost.filter_cpu_per_row,
        config.cost.startup_cost,
        operator_cost,
        rows
    );
    Ok(State {
        rows,
        cost: operator_cost,
        node: PlanNode {
            relation: table.alias.clone(),
            rows,
            cumulative_cost: operator_cost,
            operator_cost,
            explanation,
            children: Vec::new(),
        },
    })
}

fn crossing_selectivity(
    edges: &[PredicateEdge],
    left_mask: usize,
    right_mask: usize,
) -> Result<(f64, usize), String> {
    let mut selectivity = 1.0;
    let mut count = 0;
    for edge in edges {
        let left_in_left = left_mask & (1 << edge.left) != 0;
        let left_in_right = right_mask & (1 << edge.left) != 0;
        let right_in_left = left_mask & (1 << edge.right) != 0;
        let right_in_right = right_mask & (1 << edge.right) != 0;
        if (left_in_left && right_in_right) || (left_in_right && right_in_left) {
            selectivity = finite_product(selectivity, edge.selectivity, "join selectivity")?;
            count += 1;
        }
    }
    Ok((selectivity, count))
}

fn combine(
    left: &State,
    right: &State,
    left_mask: usize,
    right_mask: usize,
    edges: &[PredicateEdge],
    config: &SearchConfig,
) -> Result<State, String> {
    let (selectivity, predicate_count) = crossing_selectivity(edges, left_mask, right_mask)?;
    let rows = if selectivity == 0.0 {
        0.0
    } else {
        finite_product(
            finite_product(left.rows, right.rows, "join row estimate")?,
            selectivity,
            "join row estimate",
        )?
    };
    let (first, second, algorithm_cost, explanation) = match config.algorithm {
        JoinAlgorithm::Hash => {
            let (probe, build) = if left.rows <= right.rows {
                (right, left)
            } else {
                (left, right)
            };
            let input_rows = finite_sum(left.rows, right.rows, "hash input rows")?;
            let input_cost = finite_product(
                input_rows,
                config.cost.hash_cpu_per_row,
                "hash processing cost",
            )?;
            let build_cost = finite_product(
                build.rows,
                config.cost.hash_build_per_row,
                "hash build cost",
            )?;
            let algorithm_cost = finite_sum(input_cost, build_cost, "hash join cost")?;
            let explanation = format!(
                "hash join: probe {} rows and build {} rows; operator cost = {} startup + ({} + {}) × {} hash cost + {} × {} build cost = {}; {} equality predicates at combined selectivity {} estimate {} rows",
                probe.rows,
                build.rows,
                config.cost.startup_cost,
                left.rows,
                right.rows,
                config.cost.hash_cpu_per_row,
                build.rows,
                config.cost.hash_build_per_row,
                finite_sum(config.cost.startup_cost, algorithm_cost, "hash operator cost")?,
                predicate_count,
                selectivity,
                rows
            );
            (probe, build, algorithm_cost, explanation)
        }
        JoinAlgorithm::NestedLoop => {
            let pairs = finite_product(left.rows, right.rows, "nested-loop pair estimate")?;
            let algorithm_cost =
                finite_product(pairs, config.cost.nested_loop_pair_cost, "nested-loop cost")?;
            let explanation = format!(
                "nested loop: {} × {} = {} input row pairs × {} pair cost + {} startup = {}; {} equality predicates at combined selectivity {} estimate {} rows",
                left.rows,
                right.rows,
                pairs,
                config.cost.nested_loop_pair_cost,
                config.cost.startup_cost,
                finite_sum(config.cost.startup_cost, algorithm_cost, "nested-loop operator cost")?,
                predicate_count,
                selectivity,
                rows
            );
            (left, right, algorithm_cost, explanation)
        }
    };
    let operator_cost = finite_sum(
        config.cost.startup_cost,
        algorithm_cost,
        "join operator cost",
    )?;
    let cost = finite_sum(
        finite_sum(left.cost, right.cost, "cumulative join cost")?,
        operator_cost,
        "cumulative join cost",
    )?;
    Ok(State {
        rows,
        cost,
        node: PlanNode {
            relation: format!("({} ⋈ {})", first.node.relation, second.node.relation),
            rows,
            cumulative_cost: cost,
            operator_cost,
            explanation,
            children: vec![first.node.clone(), second.node.clone()],
        },
    })
}

fn fallback_plan(
    query: &Query,
    stats: &BTreeMap<String, TableStats>,
    edges: &[PredicateEdge],
    config: &SearchConfig,
    states_explored: usize,
    candidates_explored: usize,
) -> Result<Plan, String> {
    let mut state: Option<State> = None;
    let mut mask = 0;
    for index in 0..query.tables.len() {
        let bit = 1 << index;
        let scan = scan_state(query, stats, config, index)?;
        state = Some(match state {
            Some(previous) => combine(&previous, &scan, mask, bit, edges, config)?,
            None => scan,
        });
        mask |= bit;
    }
    let state = state.ok_or_else(|| "query has no tables".to_string())?;
    Ok(Plan {
        root: state.node,
        states_explored,
        candidates_explored,
        truncated: true,
        strategy: "bounded_fallback".into(),
        total_cost: state.cost,
        estimated_rows: state.rows,
    })
}

pub fn optimize(
    query: &Query,
    stats: &BTreeMap<String, TableStats>,
    config: &SearchConfig,
) -> Result<Plan, String> {
    if query.tables.is_empty() || query.tables.len() > 20 {
        return Err("queries must contain 1..=20 tables".into());
    }
    if config.max_states == 0 || config.max_candidates == 0 {
        return Err("max_states and max_candidates must be greater than zero".into());
    }
    if stats.is_empty() {
        return Err("table statistics are required".into());
    }
    let costs = [
        config.cost.scan_cpu_per_row,
        config.cost.filter_cpu_per_row,
        config.cost.hash_cpu_per_row,
        config.cost.hash_build_per_row,
        config.cost.nested_loop_pair_cost,
        config.cost.startup_cost,
    ];
    if costs.iter().any(|value| !value.is_finite() || *value < 0.0) {
        return Err("cost coefficients must be finite and nonnegative".into());
    }
    if !valid_selectivity(config.default_join_selectivity) {
        return Err("default join selectivity must be between zero and one".into());
    }
    for (index, table) in query.tables.iter().enumerate() {
        let table_stats = table_stats(query, stats, index)?;
        if !table_stats.rows.is_finite() || table_stats.rows < 0.0 {
            return Err(format!("invalid row count for {}", table.alias));
        }
        if !valid_selectivity(table_stats.default_filter_selectivity)
            || table_stats
                .filter_selectivities
                .values()
                .any(|value| !valid_selectivity(*value))
        {
            return Err(format!("invalid filter selectivity for {}", table.alias));
        }
        let mut filter_keys = BTreeSet::new();
        for key in table_stats.filter_selectivities.keys() {
            if !filter_keys.insert(normalized_key(key)) {
                return Err(format!(
                    "duplicate normalized filter selectivity key for {}",
                    table.alias
                ));
            }
        }
    }
    let edges = aliases_and_edges(query, config)?;
    for filter in &query.filters {
        let (alias, _) = qualified_column(&filter.column)
            .ok_or_else(|| format!("invalid filter column {}", filter.column))?;
        if !query
            .tables
            .iter()
            .any(|table| table.alias.eq_ignore_ascii_case(alias))
        {
            return Err(format!("unknown alias in filter {}", filter.column));
        }
    }

    let full_mask = (1usize << query.tables.len()) - 1;
    let mut states = BTreeMap::<usize, State>::new();
    let mut states_explored = 0;
    let mut candidates_explored = 0;
    let mut truncated = false;
    for index in 0..query.tables.len() {
        if states_explored >= config.max_states {
            truncated = true;
            break;
        }
        let state = scan_state(query, stats, config, index)?;
        states.insert(1 << index, state);
        states_explored += 1;
    }
    if states.len() != query.tables.len() {
        return fallback_plan(
            query,
            stats,
            &edges,
            config,
            states_explored,
            candidates_explored,
        );
    }

    'search: for size in 2..=query.tables.len() {
        let masks: Vec<usize> = (1..=full_mask)
            .filter(|mask| mask.count_ones() as usize == size)
            .collect();
        for mask in masks {
            if states_explored >= config.max_states {
                truncated = true;
                break 'search;
            }
            states_explored += 1;
            let mut best: Option<State> = None;
            let mut left_mask = (mask - 1) & mask;
            while left_mask > 0 {
                let right_mask = mask ^ left_mask;
                if right_mask > 0 && left_mask < right_mask {
                    if candidates_explored >= config.max_candidates {
                        truncated = true;
                        break 'search;
                    }
                    candidates_explored += 1;
                    if let (Some(left), Some(right)) =
                        (states.get(&left_mask), states.get(&right_mask))
                    {
                        let candidate =
                            combine(left, right, left_mask, right_mask, &edges, config)?;
                        if best
                            .as_ref()
                            .is_none_or(|current| candidate.cost < current.cost)
                        {
                            best = Some(candidate);
                        }
                    }
                }
                left_mask = (left_mask - 1) & mask;
            }
            let state =
                best.ok_or_else(|| "no valid partition found for join subset".to_string())?;
            states.insert(mask, state);
        }
    }
    if truncated || !states.contains_key(&full_mask) {
        return fallback_plan(
            query,
            stats,
            &edges,
            config,
            states_explored,
            candidates_explored,
        );
    }
    let state = states
        .remove(&full_mask)
        .ok_or_else(|| "complete plan state is missing".to_string())?;
    Ok(Plan {
        root: state.node,
        states_explored,
        candidates_explored,
        truncated: false,
        strategy: "dynamic_programming".into(),
        total_cost: state.cost,
        estimated_rows: state.rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(entries: &[(&str, f64)]) -> BTreeMap<String, TableStats> {
        entries
            .iter()
            .map(|(name, rows)| {
                (
                    (*name).into(),
                    TableStats {
                        rows: *rows,
                        ..Default::default()
                    },
                )
            })
            .collect()
    }

    fn leaf_aliases(node: &PlanNode, output: &mut Vec<String>) {
        if node.children.is_empty() {
            output.push(node.relation.clone());
        } else {
            for child in &node.children {
                leaf_aliases(child, output);
            }
        }
    }

    #[test]
    fn parses_aliases_filters_and_escaped_string_conjunctions() {
        let query = parse_sql(
            "SELECT * FROM users AS u JOIN orders o ON u.id=o.user_id WHERE o.note = 'rock''n AND roll' AND u.active = true",
        )
        .unwrap();
        assert_eq!(query.tables.len(), 2);
        assert_eq!(query.joins.len(), 1);
        assert_eq!(query.filters.len(), 2);
        assert_eq!(
            query.filters[0].value,
            FilterValue::String("rock'n AND roll".into())
        );
    }

    #[test]
    fn rejects_unsupported_or_ambiguous_join_syntax() {
        assert!(parse_sql("SELECT * FROM a JOIN b").is_err());
        assert!(parse_sql("SELECT * FROM a JOIN b ON a.x = a.y").is_err());
        assert!(parse_sql("SELECT * FROM a WHERE a.x = NaN").is_err());
    }

    #[test]
    fn search_is_deterministic_and_reports_bounded_fallback() {
        let query =
            parse_sql("SELECT * FROM a JOIN b ON a.id = b.a_id JOIN c ON b.id = c.b_id").unwrap();
        let table_stats = stats(&[("a", 1000.0), ("b", 10.0), ("c", 100.0)]);
        let config = SearchConfig::default();
        let plan = optimize(&query, &table_stats, &config).unwrap();
        let repeated = optimize(&query, &table_stats, &config).unwrap();
        assert_eq!(plan.total_cost, repeated.total_cost);
        assert_eq!(plan.root.relation, repeated.root.relation);
        assert!(!plan.truncated);

        let bounded = SearchConfig {
            max_states: 3,
            ..SearchConfig::default()
        };
        let limited = optimize(&query, &table_stats, &bounded).unwrap();
        assert!(limited.truncated);
        assert_eq!(limited.strategy, "bounded_fallback");
        assert!(limited.states_explored <= bounded.max_states);
        let mut leaves = Vec::new();
        leaf_aliases(&limited.root, &mut leaves);
        leaves.sort();
        assert_eq!(leaves, ["a", "b", "c"]);
    }

    #[test]
    fn join_selectivity_and_hash_build_side_are_configurable() {
        let query = parse_sql("SELECT * FROM large l JOIN small s ON l.id = s.id").unwrap();
        let table_stats = stats(&[("l", 1000.0), ("s", 10.0)]);
        let config = SearchConfig {
            default_join_selectivity: 0.25,
            join_selectivities: [("l.id=s.id".into(), 0.01)].into_iter().collect(),
            ..SearchConfig::default()
        };
        let plan = optimize(&query, &table_stats, &config).unwrap();
        assert_eq!(plan.estimated_rows, 100.0);
        assert_eq!(plan.root.children[0].relation, "l");
        assert_eq!(plan.root.children[1].relation, "s");
        assert!(plan.root.explanation.contains("build 10 rows"));
        assert!(plan.root.explanation.contains("combined selectivity 0.01"));

        let nested_config = SearchConfig {
            algorithm: JoinAlgorithm::NestedLoop,
            cost: CostConfig {
                nested_loop_pair_cost: 3.0,
                ..CostConfig::default()
            },
            ..config
        };
        let nested_plan = optimize(&query, &table_stats, &nested_config).unwrap();
        assert_eq!(nested_plan.root.operator_cost, 30_000.0);
        assert!(nested_plan.root.explanation.contains("nested loop"));
    }

    #[test]
    fn predicate_selectivity_precedes_column_fallback_case_insensitively() {
        let query = parse_sql("SELECT * FROM customers C WHERE C.region > 10").unwrap();
        let table_stats = [(
            "c".into(),
            TableStats {
                rows: 100.0,
                filter_selectivities: [("C.region".into(), 0.5), ("c.region>".into(), 0.2)]
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
        )]
        .into_iter()
        .collect();
        let plan = optimize(&query, &table_stats, &SearchConfig::default()).unwrap();
        assert_eq!(plan.estimated_rows, 20.0);

        let duplicate_keys = [(
            "c".into(),
            TableStats {
                rows: 100.0,
                filter_selectivities: [("C.region>".into(), 0.2), ("c.region >".into(), 0.3)]
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
        )]
        .into_iter()
        .collect();
        assert!(optimize(&query, &duplicate_keys, &SearchConfig::default()).is_err());
    }

    #[test]
    fn partition_budget_and_numeric_overflow_are_explicit() {
        let query =
            parse_sql("SELECT * FROM a JOIN b ON a.id = b.id JOIN c ON b.id = c.id").unwrap();
        let table_stats = stats(&[("a", 10.0), ("b", 20.0), ("c", 30.0)]);
        let bounded = SearchConfig {
            max_candidates: 1,
            ..SearchConfig::default()
        };
        let plan = optimize(&query, &table_stats, &bounded).unwrap();
        assert!(plan.truncated);
        assert_eq!(plan.candidates_explored, 1);

        let huge_stats = stats(&[("a", f64::MAX), ("b", 2.0)]);
        let two_table_query = parse_sql("SELECT * FROM a JOIN b ON a.id = b.id").unwrap();
        assert!(optimize(&two_table_query, &huge_stats, &SearchConfig::default()).is_err());
    }
}
