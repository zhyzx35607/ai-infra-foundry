use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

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
    pub distinct: f64,
    #[serde(default)]
    pub null_fraction: f64,
    #[serde(default)]
    pub histogram: Vec<Bucket>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Bucket {
    pub upper: f64,
    pub cumulative_fraction: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub tables: Vec<TableRef>,
    pub predicates: Vec<Predicate>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct TableRef {
    pub table: String,
    pub alias: String,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Operand {
    Column(String),
    Number(f64),
    String(String),
    Null,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Predicate {
    Compare(Operand, String, Operand),
    IsNull(Operand, bool),
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Estimate {
    pub rows: f64,
    pub confidence: f64,
    pub assumptions: Vec<String>,
    pub diagnostics: Vec<String>,
    pub intermediate: BTreeMap<String, f64>,
}

/// Build a deterministic equi-depth histogram with at most `max_bins` buckets.
/// Sorting uses `total_cmp`; duplicate values stay in one bucket, so bins may be
/// fewer than requested. Cumulative fractions describe non-null input values.
pub fn build_histogram(values: &[f64], max_bins: usize) -> Result<Vec<Bucket>, String> {
    if max_bins == 0 {
        return Err("max_bins must be positive".into());
    }
    if values.iter().any(|v| !v.is_finite()) {
        return Err("histogram values must be finite".into());
    }
    if values.is_empty() {
        return Ok(Vec::new());
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mut out = Vec::new();
    let mut i = 0;
    while i < sorted.len() {
        let target = (((out.len() + 1) * sorted.len()).div_ceil(max_bins)).min(sorted.len());
        let mut end = target.max(i + 1);
        while end < sorted.len() && sorted[end] == sorted[end - 1] {
            end += 1;
        }
        out.push(Bucket {
            upper: sorted[end - 1],
            cumulative_fraction: end as f64 / sorted.len() as f64,
        });
        i = end;
    }
    Ok(out)
}

pub fn parse(sql: &str) -> Result<Query, String> {
    let normalized = sql.trim().trim_end_matches(';');
    let lower = normalized.to_ascii_lowercase();
    if !lower.starts_with("select ") {
        return Err("query must start with SELECT".into());
    }
    let from = lower.find(" from ").ok_or("missing FROM")?;
    let where_pos = lower.find(" where ");
    let from_clause = &normalized[from + 6..where_pos.unwrap_or(normalized.len())];
    let mut tables = Vec::new();
    for (i, part) in from_clause.split(',').enumerate() {
        let words: Vec<_> = part.split_whitespace().collect();
        if words.is_empty() {
            return Err("empty table reference".into());
        }
        if words
            .iter()
            .any(|w| w.eq_ignore_ascii_case("join") || w.eq_ignore_ascii_case("on"))
        {
            return Err("use comma-separated tables and WHERE equality joins".into());
        }
        if words.len() > 3 || (words.len() == 3 && !words[1].eq_ignore_ascii_case("as")) {
            return Err(format!(
                "invalid table reference '{}'; use table [AS] alias",
                part.trim()
            ));
        }
        let table = clean_ident(words[0])?;
        let alias = clean_ident(if words.len() == 1 {
            words[0]
        } else {
            words[words.len() - 1]
        })?;
        if tables.iter().any(|t: &TableRef| t.alias == alias) {
            return Err(format!("duplicate alias '{alias}'"));
        }
        tables.push(TableRef { table, alias });
        if i >= 31 {
            return Err("query exceeds 32 tables".into());
        }
    }
    if tables.is_empty() {
        return Err("query has no tables".into());
    }
    let mut predicates = Vec::new();
    if let Some(pos) = where_pos {
        let clause = &normalized[pos + 7..];
        for part in split_and(clause)? {
            predicates.push(parse_predicate(part.trim())?);
        }
    }
    Ok(Query { tables, predicates })
}
fn clean_ident(s: &str) -> Result<String, String> {
    let s = s.trim_matches(|c| c == '`' || c == '"');
    if s.is_empty()
        || !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        || s.contains("..")
    {
        return Err(format!("invalid identifier '{s}'"));
    }
    Ok(s.to_ascii_lowercase())
}
fn split_and(s: &str) -> Result<Vec<&str>, String> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut quote, mut depth) = (0, None, 0usize);
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if let Some(q) = quote {
            if c == q {
                if q == '\'' && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 1;
                } else {
                    quote = None;
                }
            }
        } else {
            match c {
                '\'' | '"' => quote = Some(c),
                '(' => depth += 1,
                ')' => {
                    if depth == 0 {
                        return Err("unmatched ')'".into());
                    }
                    depth -= 1;
                }
                _ => {}
            }
            if depth == 0 && i + 5 <= bytes.len() && s[i..i + 5].eq_ignore_ascii_case(" AND ") {
                out.push(&s[start..i]);
                i += 4;
                start = i + 1;
            }
        }
        i += 1;
    }
    if quote.is_some() || depth != 0 {
        return Err("unterminated literal or parenthesis".into());
    }
    out.push(&s[start..]);
    Ok(out)
}
fn parse_predicate(s: &str) -> Result<Predicate, String> {
    let low = s.to_ascii_lowercase();
    for (needle, neg) in [(" is not null", true), (" is null", false)] {
        if low.ends_with(needle) {
            return Ok(Predicate::IsNull(
                parse_operand(s[..s.len() - needle.len()].trim())?,
                neg,
            ));
        }
    }
    for op in ["<=", ">=", "<>", "!=", "=", "<", ">"] {
        if let Some(i) = find_operator(s, op) {
            return Ok(Predicate::Compare(
                parse_operand(s[..i].trim())?,
                op.into(),
                parse_operand(s[i + op.len()..].trim())?,
            ));
        }
    }
    Err(format!("unsupported predicate '{s}'"))
}
fn find_operator(s: &str, op: &str) -> Option<usize> {
    let mut q = false;
    for (i, c) in s.char_indices() {
        if c == '\'' {
            q = !q;
        }
        if !q && s[i..].starts_with(op) {
            return Some(i);
        }
    }
    None
}
fn parse_operand(s: &str) -> Result<Operand, String> {
    let s = s.trim();
    if s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2 {
        return Ok(Operand::String(s[1..s.len() - 1].replace("''", "'")));
    }
    if s.eq_ignore_ascii_case("null") {
        return Ok(Operand::Null);
    }
    if let Ok(n) = s.parse::<f64>() {
        if n.is_finite() {
            return Ok(Operand::Number(n));
        }
    }
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        && !s.is_empty()
    {
        return Ok(Operand::Column(clean_ident(s)?));
    }
    Err(format!("unsupported operand '{s}'"))
}

pub fn estimate(query: &Query, catalog: &Catalog) -> Result<Estimate, String> {
    validate_catalog(catalog)?;
    let mut aliases = BTreeMap::new();
    let mut rows = BTreeMap::new();
    let mut confidence = 1.0;
    let mut assumptions = BTreeSet::new();
    let mut diagnostics = Vec::new();
    for t in &query.tables {
        let stats = catalog
            .tables
            .get(&t.table)
            .ok_or(format!("unknown table '{}'", t.table))?;
        aliases.insert(t.alias.clone(), t.table.clone());
        rows.insert(t.alias.clone(), stats.rows);
    }
    let catalog_tables = aliases.clone();
    assumptions.insert(
        "Conjunct selectivities are multiplied independently; correlations are not modeled.".into(),
    );
    for p in &query.predicates {
        if let Predicate::Compare(Operand::Column(a), op, Operand::Column(b)) = p {
            if op != "=" {
                continue;
            }
            let (ta, ca) = resolve(a, &aliases)?;
            let (tb, cb) = resolve(b, &aliases)?;
            if ta == tb {
                continue;
            }
            let sa = column(catalog, &catalog_tables, &ta, &ca);
            let sb = column(catalog, &catalog_tables, &tb, &cb);
            let (da, na) = sa
                .map(|x| (x.distinct, x.null_fraction))
                .unwrap_or((0.0, 0.0));
            let (db, nb) = sb
                .map(|x| (x.distinct, x.null_fraction))
                .unwrap_or((0.0, 0.0));
            let sel = if da > 0.0 && db > 0.0 {
                (1.0 - na) * (1.0 - nb) / da.max(db)
            } else {
                confidence *= 0.7;
                diagnostics.push(format!(
                    "unknown distinct count for join {a} = {b}; used 1/sqrt(max rows)"
                ));
                1.0 / rows[&ta].max(rows[&tb]).sqrt().max(1.0)
            };
            let result = rows[&ta] * rows[&tb] * sel;
            rows.insert(ta.clone(), result.min(rows[&ta] * rows[&tb]));
            rows.remove(&tb);
            for owner in aliases.values_mut() {
                if owner == &tb {
                    *owner = ta.clone();
                }
            }
            assumptions
                .insert("Equality joins use max(ndv_left, ndv_right) and exclude NULLs.".into());
        } else {
            let sel = filter_selectivity(
                p,
                (&aliases, &catalog_tables),
                catalog,
                &rows,
                &mut confidence,
                &mut diagnostics,
                &mut assumptions,
            )?;
            for r in rows.values_mut() {
                *r = (*r * sel).max(0.0);
            }
        }
    }
    let final_rows = rows.values().copied().fold(1.0, |a, b| a * b);
    let rows_final = if final_rows.is_finite() {
        final_rows.max(0.0)
    } else {
        0.0
    };
    Ok(Estimate {
        rows: rows_final,
        confidence: confidence.clamp(0.0, 1.0),
        assumptions: assumptions.into_iter().collect(),
        diagnostics,
        intermediate: rows,
    })
}
fn resolve(s: &str, aliases: &BTreeMap<String, String>) -> Result<(String, String), String> {
    let (a, c) = s
        .split_once('.')
        .ok_or(format!("column '{s}' must be qualified"))?;
    if !aliases.contains_key(a) {
        return Err(format!("unknown table alias '{a}'"));
    }
    Ok((a.into(), c.into()))
}
fn column<'a>(
    cat: &'a Catalog,
    tables: &BTreeMap<String, String>,
    alias: &str,
    col: &str,
) -> Option<&'a ColumnStats> {
    let t = cat.tables.get(tables.get(alias)?)?;
    let name = col.rsplit('.').next()?;
    t.columns.get(name)
}
fn filter_selectivity(
    p: &Predicate,
    (aliases, catalog_tables): (&BTreeMap<String, String>, &BTreeMap<String, String>),
    cat: &Catalog,
    rows: &BTreeMap<String, f64>,
    confidence: &mut f64,
    diag: &mut Vec<String>,
    assumptions: &mut BTreeSet<String>,
) -> Result<f64, String> {
    let op = match p {
        Predicate::Compare(l, op, r) => {
            if let Operand::Column(c) = l {
                Some((c, op.as_str(), r))
            } else if let Operand::Column(c) = r {
                Some((c, op.as_str(), l))
            } else {
                None
            }
        }
        Predicate::IsNull(Operand::Column(c), not) => {
            return filter_null(c, *not, aliases, catalog_tables, cat, confidence, diag)
        }
        _ => None,
    };
    if let Some((c, op, v)) = op {
        let (a, col) = resolve(c, aliases)?;
        let st = column(cat, catalog_tables, &a, &col);
        let Some(st) = st else {
            *confidence *= 0.65;
            diag.push(format!("unknown column statistics for '{c}'"));
            assumptions.insert("Unknown-column fallback selectivity is 1/10.".into());
            return Ok(0.1);
        };
        let nonnull = 1.0 - st.null_fraction.clamp(0.0, 1.0);
        let sel = match (op, v) {
            ("=", Operand::Number(n)) => {
                if !st.histogram.is_empty() {
                    hist_equal(st, *n)
                } else if st.distinct > 0.0 {
                    nonnull / st.distinct
                } else {
                    0.1
                }
            }
            ("=", Operand::String(_)) => {
                if st.distinct > 0.0 {
                    nonnull / st.distinct
                } else {
                    0.1
                }
            }
            ("=", Operand::Null) => 0.0,
            ("!=", _) | ("<>", _) => nonnull * (1.0 - 1.0 / st.distinct.max(1.0)),
            ("<", Operand::Number(n)) => hist_range(st, *n),
            (">", Operand::Number(n)) => nonnull - hist_range(st, *n),
            ("<=", Operand::Number(n)) => hist_range(st, *n),
            (">=", Operand::Number(n)) => nonnull - hist_range(st, *n),
            ("=", Operand::Column(_)) => {
                *confidence *= 0.75;
                diag.push("same-relation column comparison uses 1/sqrt(distinct)".into());
                1.0 / st.distinct.max(1.0).sqrt()
            }
            _ => {
                *confidence *= 0.8;
                diag.push(format!("unsupported statistic for predicate on '{c}'"));
                0.1
            }
        };
        return Ok(sel.clamp(0.0, 1.0));
    }
    if let Predicate::IsNull(Operand::Column(c), not) = p {
        return filter_null(c, *not, aliases, catalog_tables, cat, confidence, diag);
    }
    *confidence *= 0.6;
    diag.push(
        "constant predicate or unsupported expression uses conservative selectivity 0.1".into(),
    );
    let _ = rows;
    Ok(0.1)
}
fn filter_null(
    c: &str,
    not: bool,
    aliases: &BTreeMap<String, String>,
    catalog_tables: &BTreeMap<String, String>,
    cat: &Catalog,
    confidence: &mut f64,
    diag: &mut Vec<String>,
) -> Result<f64, String> {
    let (a, col) = resolve(c, aliases)?;
    if let Some(s) = column(cat, catalog_tables, &a, &col) {
        Ok(if not {
            1.0 - s.null_fraction.clamp(0.0, 1.0)
        } else {
            s.null_fraction.clamp(0.0, 1.0)
        })
    } else {
        *confidence *= 0.65;
        diag.push(format!("unknown null fraction for '{c}'; assumed 0.1"));
        Ok(if not { 0.9 } else { 0.1 })
    }
}
fn hist_equal(s: &ColumnStats, n: f64) -> f64 {
    if s.histogram.is_empty() {
        return 0.1;
    }
    let upper = s
        .histogram
        .iter()
        .find(|b| n <= b.upper)
        .map(|b| b.cumulative_fraction)
        .unwrap_or(1.0);
    let prev = s
        .histogram
        .iter()
        .take_while(|b| b.upper < n)
        .last()
        .map(|b| b.cumulative_fraction)
        .unwrap_or(0.0);
    (upper - prev).clamp(0.0, 1.0)
}
fn hist_range(s: &ColumnStats, n: f64) -> f64 {
    s.histogram
        .iter()
        .find(|b| n <= b.upper)
        .map(|b| b.cumulative_fraction.clamp(0.0, 1.0) * (1.0 - s.null_fraction))
        .unwrap_or(1.0 - s.null_fraction)
}
fn validate_catalog(cat: &Catalog) -> Result<(), String> {
    for (name, t) in &cat.tables {
        if !t.rows.is_finite() || t.rows < 0.0 {
            return Err(format!("invalid row count for '{name}'"));
        }
        for (c, s) in &t.columns {
            if !s.distinct.is_finite()
                || s.distinct < 0.0
                || !s.null_fraction.is_finite()
                || !(0.0..=1.0).contains(&s.null_fraction)
            {
                return Err(format!("invalid statistics for '{name}.{c}'"));
            }
            let mut last = -f64::INFINITY;
            for b in &s.histogram {
                if !b.upper.is_finite()
                    || b.upper < last
                    || !b.cumulative_fraction.is_finite()
                    || !(0.0..=1.0).contains(&b.cumulative_fraction)
                {
                    return Err(format!("invalid histogram for '{name}.{c}'"));
                }
                last = b.upper;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cat() -> Catalog {
        serde_json::from_str(r#"{"tables":{"users":{"rows":1000,"columns":{"id":{"distinct":1000},"age":{"distinct":80,"null_fraction":0.1,"histogram":[{"upper":20,"cumulative_fraction":0.4},{"upper":80,"cumulative_fraction":0.9}]}}},"orders":{"rows":5000,"columns":{"user_id":{"distinct":900,"null_fraction":0.02},"amount":{"distinct":1000}}}}}"#).unwrap()
    }
    #[test]
    fn parser_handles_conjunctions_and_rejects_out_of_scope() {
        assert_eq!(
            parse("select * from users u, orders o where u.id = o.user_id and u.age >= 20")
                .unwrap()
                .predicates
                .len(),
            2
        );
        assert!(parse("select * from users join orders on users.id=orders.user_id").is_err());
    }
    #[test]
    fn estimates_join_skew_null_and_unknown_stats() {
        let q=parse("select * from users u, orders o where u.id = o.user_id and u.age < 20 and o.amount = 3").unwrap();
        let e = estimate(&q, &cat()).unwrap();
        assert!(e.rows.is_finite() && e.rows >= 0.0);
        assert!(e.rows < 5_000_000.0);
        assert!(e.assumptions.len() >= 2);
        let q = parse("select * from users u where u.missing = 2").unwrap();
        let e = estimate(&q, &cat()).unwrap();
        assert!(e.confidence < 1.0 && !e.diagnostics.is_empty());
    }
    #[test]
    fn deterministic_bounded_histograms_and_uniform_skew_estimates() {
        let uniform: Vec<f64> = (0..100).map(|x| x as f64).collect();
        let h = build_histogram(&uniform, 10).unwrap();
        assert!(h.len() <= 10);
        assert_eq!(h, build_histogram(&uniform, 10).unwrap());
        assert!((h.last().unwrap().cumulative_fraction - 1.0).abs() < 1e-12);
        let skew = vec![1.0; 90]
            .into_iter()
            .chain((10..20).map(f64::from))
            .collect::<Vec<_>>();
        assert!(build_histogram(&skew, 5).unwrap().len() <= 5);
        assert!(build_histogram(&uniform, 0).is_err());
    }
    #[test]
    fn null_filter_uses_fraction() {
        let q = parse("select * from users u where u.age is null").unwrap();
        assert!((estimate(&q, &cat()).unwrap().rows - 100.0).abs() < 1e-8);
    }

    #[test]
    fn fixture_aliases_resolve_histogram_statistics() {
        #[derive(Deserialize)]
        struct Input {
            sql: String,
            statistics: Catalog,
        }
        let input: Input =
            serde_json::from_str(include_str!("../fixtures/multi_join.json")).unwrap();
        let result = estimate(&parse(&input.sql).unwrap(), &input.statistics).unwrap();
        assert!((result.rows - 1.764).abs() < 1e-9);
        assert!(result.diagnostics.is_empty());
    }
}
