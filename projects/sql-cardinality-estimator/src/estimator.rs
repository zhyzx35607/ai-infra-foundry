use crate::{
    Bucket, Catalog, ColumnStats, Confidence, LogicalPlan, OperatorEstimate, PlanEstimate,
    Predicate, Scalar,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
struct RelationState {
    rows: f64,
    aliases: BTreeMap<String, String>,
    distinct: BTreeMap<String, f64>,
    null_fraction: BTreeMap<String, f64>,
    filtered_columns: BTreeSet<String>,
    equality_values: BTreeMap<String, Scalar>,
    range_bounds: BTreeMap<String, NumericRange>,
    confidence: f64,
}

#[derive(Clone, Copy, Debug)]
struct RangeBound {
    value: f64,
    inclusive: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct NumericRange {
    lower: Option<RangeBound>,
    upper: Option<RangeBound>,
}

impl NumericRange {
    fn intersect(self, other: Self) -> Self {
        Self {
            lower: stronger_lower(self.lower, other.lower),
            upper: stronger_upper(self.upper, other.upper),
        }
    }

    fn is_empty(self) -> bool {
        match (self.lower, self.upper) {
            (Some(lower), Some(upper)) => {
                lower.value > upper.value
                    || (lower.value == upper.value && !(lower.inclusive && upper.inclusive))
            }
            _ => false,
        }
    }

    fn contains(self, value: f64) -> bool {
        let above_lower = match self.lower {
            Some(lower) if lower.inclusive => value >= lower.value,
            Some(lower) => value > lower.value,
            None => true,
        };
        let below_upper = match self.upper {
            Some(upper) if upper.inclusive => value <= upper.value,
            Some(upper) => value < upper.value,
            None => true,
        };
        above_lower && below_upper
    }
}

fn stronger_lower(left: Option<RangeBound>, right: Option<RangeBound>) -> Option<RangeBound> {
    match (left, right) {
        (Some(a), Some(b)) if a.value > b.value => Some(a),
        (Some(a), Some(b)) if b.value > a.value => Some(b),
        (Some(a), Some(b)) => Some(RangeBound {
            value: a.value,
            inclusive: a.inclusive && b.inclusive,
        }),
        (Some(bound), None) | (None, Some(bound)) => Some(bound),
        (None, None) => None,
    }
}

fn stronger_upper(left: Option<RangeBound>, right: Option<RangeBound>) -> Option<RangeBound> {
    match (left, right) {
        (Some(a), Some(b)) if a.value < b.value => Some(a),
        (Some(a), Some(b)) if b.value < a.value => Some(b),
        (Some(a), Some(b)) => Some(RangeBound {
            value: a.value,
            inclusive: a.inclusive && b.inclusive,
        }),
        (Some(bound), None) | (None, Some(bound)) => Some(bound),
        (None, None) => None,
    }
}

#[derive(Default)]
struct Evaluation {
    operators: Vec<OperatorEstimate>,
    ids: BTreeSet<String>,
}

/// Estimate a typed plan. Operators are reported in postorder (inputs before
/// consumers), so every intermediate cardinality is directly inspectable.
pub fn estimate_plan(plan: &LogicalPlan, catalog: &Catalog) -> Result<PlanEstimate, String> {
    validate_catalog(catalog)?;
    let mut evaluation = Evaluation::default();
    let state = evaluate(plan, catalog, &mut evaluation)?;
    Ok(PlanEstimate {
        estimated_rows: state.rows,
        operators: evaluation.operators,
    })
}

fn evaluate(
    plan: &LogicalPlan,
    catalog: &Catalog,
    evaluation: &mut Evaluation,
) -> Result<RelationState, String> {
    let id = plan_id(plan);
    if id.trim().is_empty() || !evaluation.ids.insert(id.to_owned()) {
        return Err(format!("operator id '{id}' is empty or duplicated"));
    }

    match plan {
        LogicalPlan::Scan { table, alias, .. } => {
            let stats = catalog
                .tables
                .get(table)
                .ok_or_else(|| format!("unknown table '{table}'"))?;
            let name = alias.as_deref().unwrap_or(table);
            validate_identifier(name, "table alias")?;
            let mut aliases = BTreeMap::new();
            aliases.insert(name.to_owned(), table.to_owned());
            let mut distinct = BTreeMap::new();
            let mut null_fraction = BTreeMap::new();
            for (column, column_stats) in &stats.columns {
                validate_identifier(column, "column name")?;
                let reference = format!("{name}.{column}");
                distinct.insert(reference.clone(), column_stats.distinct.min(stats.rows));
                null_fraction.insert(reference, column_stats.null_fraction);
            }
            let state = RelationState {
                rows: stats.rows,
                aliases,
                distinct,
                null_fraction,
                filtered_columns: BTreeSet::new(),
                equality_values: BTreeMap::new(),
                range_bounds: BTreeMap::new(),
                confidence: 1.0,
            };
            push_operator(evaluation, id, "scan", &state, vec![], vec![]);
            Ok(state)
        }
        LogicalPlan::Filter {
            input, predicate, ..
        } => {
            let mut state = evaluate(input, catalog, evaluation)?;
            let mut assumptions = BTreeSet::new();
            let mut diagnostics = Vec::new();
            let selectivity = estimate_predicate(
                predicate,
                catalog,
                &state,
                &mut assumptions,
                &mut diagnostics,
            )?;
            state.rows = bounded_rows(state.rows * selectivity, state.rows);
            state.confidence *= predicate_confidence(predicate, &state, catalog);
            refine_after_predicate(predicate, &mut state);
            if matches!(predicate, Predicate::And { .. }) {
                assumptions.insert(
                    "Conjunct selectivities are multiplied independently; correlations are not modeled.".into(),
                );
            }
            push_operator(
                evaluation,
                id,
                "filter",
                &state,
                assumptions.into_iter().collect(),
                diagnostics,
            );
            Ok(state)
        }
        LogicalPlan::Join {
            left, right, keys, ..
        } => {
            if keys.is_empty() {
                return Err(format!("join '{id}' requires at least one equi-join key"));
            }
            let left_state = evaluate(left, catalog, evaluation)?;
            let right_state = evaluate(right, catalog, evaluation)?;
            if left_state
                .aliases
                .keys()
                .any(|alias| right_state.aliases.contains_key(alias))
            {
                return Err(format!("join '{id}' has duplicate aliases on both inputs"));
            }
            let mut assumptions = BTreeSet::from([
                "Equi-join keys are independent; key correlations are not modeled.".to_owned(),
                "Join output is capped at the Cartesian product of its inputs.".to_owned(),
            ]);
            let mut diagnostics = Vec::new();
            let mut selectivity = 1.0;
            let mut seen_keys = BTreeSet::new();
            for key in keys {
                if !seen_keys.insert((key.left.as_str(), key.right.as_str())) {
                    return Err(format!(
                        "join '{id}' repeats key '{} = {}'",
                        key.left, key.right
                    ));
                }
                let left_ref = resolve_column(&key.left, &left_state)?;
                let right_ref = resolve_column(&key.right, &right_state)?;
                let left_stats = lookup_column(catalog, &left_state, &left_ref);
                let right_stats = lookup_column(catalog, &right_state, &right_ref);
                let left_ndv = left_state
                    .distinct
                    .get(&left_ref)
                    .copied()
                    .or_else(|| left_stats.map(|s| s.distinct.min(left_state.rows)));
                let right_ndv = right_state
                    .distinct
                    .get(&right_ref)
                    .copied()
                    .or_else(|| right_stats.map(|s| s.distinct.min(right_state.rows)));
                let left_null = left_state
                    .null_fraction
                    .get(&left_ref)
                    .copied()
                    .or_else(|| left_stats.map(|s| s.null_fraction))
                    .unwrap_or(0.1);
                let right_null = right_state
                    .null_fraction
                    .get(&right_ref)
                    .copied()
                    .or_else(|| right_stats.map(|s| s.null_fraction))
                    .unwrap_or(0.1);
                if left_null >= 1.0 || right_null >= 1.0 {
                    selectivity = 0.0;
                    continue;
                }
                match (
                    left_ndv.filter(|n| *n > 0.0),
                    right_ndv.filter(|n| *n > 0.0),
                ) {
                    (Some(a), Some(b)) => {
                        selectivity *= (1.0 - left_null) * (1.0 - right_null) / a.max(b);
                    }
                    _ => {
                        let left_nonnull = left_state.rows * (1.0 - left_null);
                        let right_nonnull = right_state.rows * (1.0 - right_null);
                        let fallback = 1.0 / left_nonnull.max(right_nonnull).sqrt().max(1.0);
                        selectivity *= fallback;
                        diagnostics.push(format!(
                            "missing positive distinct count for join {} = {}; used 1/sqrt(max(non-null input rows, 1))",
                            key.left, key.right
                        ));
                        assumptions.insert(
                            "Missing join distinct counts use 1/sqrt(max(non-null input rows, 1))."
                                .into(),
                        );
                    }
                }
            }
            let product = saturating_product(left_state.rows, right_state.rows);
            let rows = bounded_rows(saturating_product(product, selectivity), product);
            let mut joined = merge_states(left_state, right_state, rows);
            joined.confidence *= 0.9;
            if diagnostics
                .iter()
                .any(|d| d.starts_with("missing positive"))
            {
                joined.confidence *= 0.65;
            }
            push_operator(
                evaluation,
                id,
                "join",
                &joined,
                assumptions.into_iter().collect(),
                diagnostics,
            );
            Ok(joined)
        }
        LogicalPlan::GroupBy { input, columns, .. } => {
            let mut state = evaluate(input, catalog, evaluation)?;
            let mut assumptions = BTreeSet::from([
                "Grouping-column distinct counts are treated as independent.".to_owned(),
                "NULL values contribute one group when the column has a nonzero null fraction."
                    .to_owned(),
            ]);
            let mut diagnostics = Vec::new();
            let rows = if columns.is_empty() {
                1.0
            } else if state.rows == 0.0 {
                0.0
            } else {
                let mut product = 1.0;
                let mut seen = BTreeSet::new();
                for column in columns {
                    let reference = resolve_column(column, &state)?;
                    if !seen.insert(reference.clone()) {
                        return Err(format!("group_by '{id}' repeats column '{column}'"));
                    }
                    let base_stats = lookup_column(catalog, &state, &reference);
                    let null_fraction = state
                        .null_fraction
                        .get(&reference)
                        .copied()
                        .or_else(|| base_stats.map(|s| s.null_fraction));
                    let distinct = state
                        .distinct
                        .get(&reference)
                        .copied()
                        .or_else(|| base_stats.map(|s| s.distinct.min(state.rows)));
                    let groups = match distinct.filter(|n| n.is_finite() && *n >= 0.0) {
                        Some(ndv) => {
                            ndv.min(state.rows)
                                + if null_fraction.unwrap_or(0.1) > 0.0 {
                                    1.0
                                } else {
                                    0.0
                                }
                        }
                        None => {
                            state.confidence *= 0.65;
                            diagnostics.push(format!(
                                "missing distinct count for grouping column '{column}'; used sqrt(input rows)"
                            ));
                            assumptions.insert(
                                "Missing grouping distinct counts use sqrt(input rows).".into(),
                            );
                            state.rows.sqrt().max(1.0)
                        }
                    };
                    product *= groups.min(state.rows).max(1.0);
                    if !product.is_finite() || product >= state.rows {
                        product = state.rows;
                    }
                }
                product.min(state.rows)
            };
            state.rows = bounded_rows(rows, state.rows.max(1.0));
            state.confidence *= 0.9;
            for ndv in state.distinct.values_mut() {
                *ndv = ndv.min(state.rows);
            }
            push_operator(
                evaluation,
                id,
                "group_by",
                &state,
                assumptions.into_iter().collect(),
                diagnostics,
            );
            Ok(state)
        }
    }
}

fn plan_id(plan: &LogicalPlan) -> &str {
    match plan {
        LogicalPlan::Scan { id, .. }
        | LogicalPlan::Filter { id, .. }
        | LogicalPlan::Join { id, .. }
        | LogicalPlan::GroupBy { id, .. } => id,
    }
}

fn push_operator(
    evaluation: &mut Evaluation,
    id: &str,
    operator: &'static str,
    state: &RelationState,
    assumptions: Vec<String>,
    diagnostics: Vec<String>,
) {
    evaluation.operators.push(OperatorEstimate {
        id: id.to_owned(),
        operator,
        estimated_rows: state.rows,
        confidence: confidence(state.confidence),
        assumptions,
        diagnostics,
    });
}

fn confidence(score: f64) -> Confidence {
    let score = if score.is_finite() {
        score.clamp(0.0, 1.0)
    } else {
        0.0
    };
    Confidence {
        score,
        level: if score >= 0.85 {
            "high"
        } else if score >= 0.6 {
            "medium"
        } else {
            "low"
        },
    }
}

fn merge_states(left: RelationState, right: RelationState, rows: f64) -> RelationState {
    let mut aliases = left.aliases;
    aliases.extend(right.aliases);
    let mut distinct = left.distinct;
    distinct.extend(right.distinct);
    for value in distinct.values_mut() {
        *value = value.min(rows);
    }
    let mut null_fraction = left.null_fraction;
    null_fraction.extend(right.null_fraction);
    let mut filtered_columns = left.filtered_columns;
    filtered_columns.extend(right.filtered_columns);
    let mut equality_values = left.equality_values;
    equality_values.extend(right.equality_values);
    let mut range_bounds = left.range_bounds;
    range_bounds.extend(right.range_bounds);
    RelationState {
        rows,
        aliases,
        distinct,
        null_fraction,
        filtered_columns,
        equality_values,
        range_bounds,
        confidence: left.confidence.min(right.confidence),
    }
}

fn estimate_predicate(
    predicate: &Predicate,
    catalog: &Catalog,
    state: &RelationState,
    assumptions: &mut BTreeSet<String>,
    diagnostics: &mut Vec<String>,
) -> Result<f64, String> {
    match predicate {
        Predicate::And { terms } => {
            if terms.is_empty() {
                return Err("AND predicate must contain at least one term".into());
            }
            let mut selectivity = 1.0;
            let mut conditional = state.clone();
            for term in terms {
                let term_selectivity =
                    estimate_predicate(term, catalog, &conditional, assumptions, diagnostics)?;
                selectivity *= term_selectivity;
                conditional.rows =
                    bounded_rows(conditional.rows * term_selectivity, conditional.rows);
                refine_after_predicate(term, &mut conditional);
            }
            assumptions.insert(
                "Conjunct selectivities are multiplied independently; correlations are not modeled.".into(),
            );
            Ok(selectivity.clamp(0.0, 1.0))
        }
        Predicate::Eq { column, value } => {
            let reference = resolve_column(column, state)?;
            if let Some(previous) = state.equality_values.get(&reference) {
                return Ok(if scalar_equal(previous, value) {
                    1.0
                } else {
                    0.0
                });
            }
            let stats = lookup_column(catalog, state, &reference);
            let Some(stats) = stats else {
                diagnostics.push(format!(
                    "missing statistics for '{column}'; equality fallback is 1/10"
                ));
                assumptions
                    .insert("Missing column statistics use equality selectivity 0.1.".into());
                return Ok(0.1);
            };
            let null_fraction = state
                .null_fraction
                .get(&reference)
                .copied()
                .unwrap_or(stats.null_fraction);
            let distinct = state
                .distinct
                .get(&reference)
                .copied()
                .unwrap_or(stats.distinct);
            let nonnull = 1.0 - null_fraction;
            assumptions.insert(
                "Equality uses uniform frequency among distinct non-null values unless a singleton histogram bucket identifies the value.".into(),
            );
            match value {
                Scalar::Null(_) => Ok(0.0),
                Scalar::Number(number) => {
                    if !number.is_finite() {
                        return Err(format!("non-finite equality literal for '{column}'"));
                    }
                    if state
                        .range_bounds
                        .get(&reference)
                        .is_some_and(|bounds| !bounds.contains(*number))
                    {
                        return Ok(0.0);
                    }
                    if !state.filtered_columns.contains(&reference) {
                        if let Some(frequency) =
                            singleton_bucket_frequency(&stats.histogram, *number)
                        {
                            Ok(nonnull * frequency)
                        } else if let Some(histogram) =
                            histogram_equality_mass(&stats.histogram, *number)
                        {
                            let local_ndv = (distinct * histogram).ceil().max(1.0);
                            Ok(nonnull * histogram / local_ndv)
                        } else if !stats.histogram.is_empty() {
                            Ok(0.0)
                        } else if distinct > 0.0 {
                            Ok(nonnull / distinct)
                        } else {
                            diagnostics.push(format!(
                                "missing positive distinct count for '{column}'; equality fallback is 1/10"
                            ));
                            assumptions.insert(
                                "Missing distinct counts use equality selectivity 0.1.".into(),
                            );
                            Ok(nonnull * 0.1)
                        }
                    } else if distinct > 0.0 {
                        Ok(nonnull / distinct)
                    } else {
                        Ok(0.0)
                    }
                }
                Scalar::String(_) => {
                    if distinct > 0.0 {
                        Ok(nonnull / distinct)
                    } else {
                        diagnostics.push(format!(
                            "missing positive distinct count for '{column}'; equality fallback is 1/10"
                        ));
                        assumptions
                            .insert("Missing distinct counts use equality selectivity 0.1.".into());
                        Ok(nonnull * 0.1)
                    }
                }
            }
        }
        Predicate::Range {
            column,
            lower,
            upper,
            include_lower,
            include_upper,
        } => {
            if lower.is_some_and(|n| !n.is_finite()) || upper.is_some_and(|n| !n.is_finite()) {
                return Err(format!("non-finite range bound for '{column}'"));
            }
            if lower.zip(*upper).is_some_and(|(lo, hi)| lo > hi) {
                return Ok(0.0);
            }
            let reference = resolve_column(column, state)?;
            if let (Some(lo), Some(hi)) = (lower, upper) {
                if lo == hi {
                    if *include_lower && *include_upper {
                        return estimate_predicate(
                            &Predicate::Eq {
                                column: column.clone(),
                                value: Scalar::Number(*lo),
                            },
                            catalog,
                            state,
                            assumptions,
                            diagnostics,
                        );
                    }
                    return Ok(0.0);
                }
            }
            if let Some(Scalar::Number(previous_value)) = state.equality_values.get(&reference) {
                let above_lower = match lower {
                    Some(bound) if *include_lower => *previous_value >= *bound,
                    Some(bound) => *previous_value > *bound,
                    None => true,
                };
                let below_upper = match upper {
                    Some(bound) if *include_upper => *previous_value <= *bound,
                    Some(bound) => *previous_value < *bound,
                    None => true,
                };
                return Ok(if above_lower && below_upper { 1.0 } else { 0.0 });
            }
            let requested = NumericRange {
                lower: lower.map(|value| RangeBound {
                    value,
                    inclusive: *include_lower,
                }),
                upper: upper.map(|value| RangeBound {
                    value,
                    inclusive: *include_upper,
                }),
            };
            let previous_range = state.range_bounds.get(&reference).copied();
            let effective_range = previous_range
                .map(|previous| previous.intersect(requested))
                .unwrap_or(requested);
            if effective_range.is_empty() {
                return Ok(0.0);
            }
            let stats = lookup_column(catalog, state, &reference);
            let null_fraction = state
                .null_fraction
                .get(&reference)
                .copied()
                .or_else(|| stats.map(|column_stats| column_stats.null_fraction))
                .unwrap_or(0.1);
            if let Some(previous_range) = previous_range {
                if let Some(stats) = stats.filter(|column_stats| !column_stats.histogram.is_empty())
                {
                    let previous_mass = histogram_range_mass(&stats.histogram, previous_range);
                    if previous_mass <= 0.0 {
                        return Ok(0.0);
                    }
                    let overlap_mass = histogram_range_mass(&stats.histogram, effective_range);
                    assumptions.insert(
                        "Repeated ranges use the histogram mass of their intersection divided by the prior range mass.".into(),
                    );
                    return Ok((overlap_mass / previous_mass).clamp(0.0, 1.0));
                }
                diagnostics.push(format!(
                    "missing conditional histogram for repeated range on '{column}'; used selectivity 1/3"
                ));
                assumptions.insert(
                    "Repeated ranges without histograms use conditional selectivity 1/3.".into(),
                );
                return Ok(1.0 / 3.0);
            }
            let Some(stats) = stats else {
                diagnostics.push(format!(
                    "missing statistics for '{column}'; range fallback is 1/3"
                ));
                assumptions.insert("Missing column statistics use range selectivity 1/3.".into());
                return Ok(1.0 / 3.0);
            };
            if stats.histogram.is_empty() {
                diagnostics.push(format!(
                    "missing histogram for '{column}'; numeric range fallback is 1/3"
                ));
                assumptions.insert("Missing histograms use numeric range selectivity 1/3.".into());
                return Ok((1.0 - null_fraction) / 3.0);
            }
            assumptions.insert(
                "Numeric ranges interpolate uniformly inside histogram buckets; absent lower bounds use step estimates.".into(),
            );
            Ok(histogram_range_mass(&stats.histogram, effective_range) * (1.0 - null_fraction))
        }
        Predicate::IsNull { column, is_null } => {
            let reference = resolve_column(column, state)?;
            let null_fraction = state.null_fraction.get(&reference).copied().or_else(|| {
                lookup_column(catalog, state, &reference).map(|stats| stats.null_fraction)
            });
            let Some(null_fraction) = null_fraction else {
                diagnostics.push(format!(
                    "missing statistics for '{column}'; assumed null fraction 0.1"
                ));
                assumptions.insert("Missing null fractions default to 0.1.".into());
                return Ok(if *is_null { 0.1 } else { 0.9 });
            };
            assumptions.insert("IS NULL uses the recorded null fraction.".into());
            Ok(if *is_null {
                null_fraction
            } else {
                1.0 - null_fraction
            })
        }
    }
}

fn predicate_confidence(predicate: &Predicate, state: &RelationState, catalog: &Catalog) -> f64 {
    match predicate {
        Predicate::And { terms } => terms
            .iter()
            .map(|term| predicate_confidence(term, state, catalog))
            .fold(1.0, f64::min),
        Predicate::Eq { column, .. } => {
            lookup_ref_stats(column, state, catalog).map_or(0.65, |s| {
                if s.distinct > 0.0 || !s.histogram.is_empty() {
                    1.0
                } else {
                    0.7
                }
            })
        }
        Predicate::Range { column, .. } => lookup_ref_stats(column, state, catalog)
            .map_or(0.6, |s| if s.histogram.is_empty() { 0.65 } else { 0.9 }),
        Predicate::IsNull { column, .. } => {
            lookup_ref_stats(column, state, catalog).map_or(0.65, |_| 1.0)
        }
    }
}

fn lookup_ref_stats<'a>(
    reference: &str,
    state: &RelationState,
    catalog: &'a Catalog,
) -> Option<&'a ColumnStats> {
    let normalized = resolve_column(reference, state).ok()?;
    lookup_column(catalog, state, &normalized)
}

fn refine_after_predicate(predicate: &Predicate, state: &mut RelationState) {
    match predicate {
        Predicate::And { terms } => {
            for term in terms {
                refine_after_predicate(term, state);
            }
        }
        Predicate::Eq { column, value } => {
            if let Ok(reference) = resolve_column(column, state) {
                state
                    .distinct
                    .insert(reference.clone(), 1.0_f64.min(state.rows));
                state.null_fraction.insert(reference.clone(), 0.0);
                state.filtered_columns.insert(reference.clone());
                state.equality_values.insert(reference, value.clone());
            }
        }
        Predicate::Range {
            column,
            lower,
            upper,
            include_lower,
            include_upper,
        } => {
            if let Ok(reference) = resolve_column(column, state) {
                if let Some(ndv) = state.distinct.get_mut(&reference) {
                    *ndv = ndv.min(state.rows);
                }
                state.null_fraction.insert(reference.clone(), 0.0);
                state.filtered_columns.insert(reference.clone());
                let incoming = NumericRange {
                    lower: lower.map(|value| RangeBound {
                        value,
                        inclusive: *include_lower,
                    }),
                    upper: upper.map(|value| RangeBound {
                        value,
                        inclusive: *include_upper,
                    }),
                };
                let effective = state
                    .range_bounds
                    .get(&reference)
                    .copied()
                    .map(|previous| previous.intersect(incoming))
                    .unwrap_or(incoming);
                state.range_bounds.insert(reference, effective);
            }
        }
        Predicate::IsNull { column, is_null } => {
            if let Ok(reference) = resolve_column(column, state) {
                state.distinct.insert(
                    reference.clone(),
                    if *is_null {
                        1.0
                    } else {
                        state.distinct.get(&reference).copied().unwrap_or(0.0)
                    },
                );
                state
                    .null_fraction
                    .insert(reference.clone(), if *is_null { 1.0 } else { 0.0 });
                state.filtered_columns.insert(reference);
            }
        }
    }
}

fn scalar_equal(left: &Scalar, right: &Scalar) -> bool {
    match (left, right) {
        (Scalar::Number(a), Scalar::Number(b)) => a == b,
        (Scalar::String(a), Scalar::String(b)) => a == b,
        (Scalar::Null(_), Scalar::Null(_)) => true,
        _ => false,
    }
}

fn resolve_column(reference: &str, state: &RelationState) -> Result<String, String> {
    let (alias, column) = reference.split_once('.').ok_or_else(|| {
        format!("column reference '{reference}' must be qualified as alias.column")
    })?;
    if alias.is_empty() || column.is_empty() || column.contains('.') {
        return Err(format!("invalid qualified column reference '{reference}'"));
    }
    if !state.aliases.contains_key(alias) {
        return Err(format!("unknown table alias '{alias}' in '{reference}'"));
    }
    Ok(format!("{alias}.{column}"))
}

fn lookup_column<'a>(
    catalog: &'a Catalog,
    state: &RelationState,
    reference: &str,
) -> Option<&'a ColumnStats> {
    let (alias, column) = reference.split_once('.')?;
    catalog
        .tables
        .get(state.aliases.get(alias)?)?
        .columns
        .get(column)
}

fn histogram_cdf(histogram: &[Bucket], value: f64, inclusive: bool) -> f64 {
    let mut previous_cdf = 0.0;
    let mut previous_upper = None;
    for bucket in histogram {
        if value > bucket.upper || (value == bucket.upper && inclusive) {
            previous_cdf = bucket.cumulative_fraction;
            previous_upper = Some(bucket.upper);
            continue;
        }
        if value == bucket.upper {
            return if bucket.lower == Some(bucket.upper) {
                previous_cdf
            } else {
                bucket.cumulative_fraction
            };
        }
        let mass = (bucket.cumulative_fraction - previous_cdf).max(0.0);
        if value < bucket.upper {
            if let Some(lower) = bucket.lower {
                if value <= lower {
                    return previous_cdf;
                }
                let width = bucket.upper - lower;
                if width > 0.0 {
                    return previous_cdf + mass * ((value - lower) / width).clamp(0.0, 1.0);
                }
                return previous_cdf;
            }
            if let Some(lower) = previous_upper {
                if value <= lower {
                    return previous_cdf;
                }
                let width = bucket.upper - lower;
                if width > 0.0 {
                    return previous_cdf + mass * ((value - lower) / width).clamp(0.0, 1.0);
                }
            }
            return bucket.cumulative_fraction;
        }
        return previous_cdf;
    }
    previous_cdf
}

fn histogram_range_mass(histogram: &[Bucket], range: NumericRange) -> f64 {
    if range.is_empty() {
        return 0.0;
    }
    let lower_cdf = range.lower.map_or(0.0, |bound| {
        histogram_cdf(histogram, bound.value, !bound.inclusive)
    });
    let upper_cdf = range.upper.map_or(1.0, |bound| {
        histogram_cdf(histogram, bound.value, bound.inclusive)
    });
    (upper_cdf - lower_cdf).max(0.0)
}

fn histogram_equality_mass(histogram: &[Bucket], value: f64) -> Option<f64> {
    let mut previous = 0.0;
    for bucket in histogram {
        if value <= bucket.upper {
            if bucket.lower.is_some_and(|lower| value < lower) {
                return None;
            }
            return Some((bucket.cumulative_fraction - previous).max(0.0));
        }
        previous = bucket.cumulative_fraction;
    }
    None
}

fn singleton_bucket_frequency(histogram: &[Bucket], value: f64) -> Option<f64> {
    let mut previous = 0.0;
    for bucket in histogram {
        let mass = (bucket.cumulative_fraction - previous).max(0.0);
        if bucket.lower == Some(value) && bucket.upper == value {
            return Some(mass);
        }
        if value <= bucket.upper {
            return None;
        }
        previous = bucket.cumulative_fraction;
    }
    None
}

fn bounded_rows(rows: f64, cap: f64) -> f64 {
    if !rows.is_finite() || rows <= 0.0 {
        0.0
    } else if cap.is_finite() {
        rows.min(cap.max(0.0))
    } else {
        rows
    }
}

fn saturating_product(left: f64, right: f64) -> f64 {
    let product = left * right;
    if product.is_finite() {
        product
    } else {
        f64::MAX
    }
}

fn validate_identifier(value: &str, kind: &str) -> Result<(), String> {
    if value.is_empty()
        || !value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return Err(format!("invalid {kind} '{value}'"));
    }
    Ok(())
}

fn validate_catalog(catalog: &Catalog) -> Result<(), String> {
    for (name, table) in &catalog.tables {
        if !table.rows.is_finite() || table.rows < 0.0 {
            return Err(format!("invalid row count for '{name}'"));
        }
        for (column, stats) in &table.columns {
            if !stats.distinct.is_finite()
                || stats.distinct < 0.0
                || !stats.null_fraction.is_finite()
                || !(0.0..=1.0).contains(&stats.null_fraction)
            {
                return Err(format!("invalid statistics for '{name}.{column}'"));
            }
            let mut last_upper = f64::NEG_INFINITY;
            let mut last_cdf = 0.0;
            for bucket in &stats.histogram {
                if !bucket.upper.is_finite()
                    || bucket.upper <= last_upper
                    || bucket
                        .lower
                        .is_some_and(|lower| !lower.is_finite() || lower > bucket.upper)
                    || bucket.lower.is_some_and(|lower| lower < last_upper)
                    || !bucket.cumulative_fraction.is_finite()
                    || !(last_cdf..=1.0).contains(&bucket.cumulative_fraction)
                {
                    return Err(format!("invalid histogram for '{name}.{column}'"));
                }
                last_upper = bucket.upper;
                last_cdf = bucket.cumulative_fraction;
            }
            if !stats.histogram.is_empty() && (last_cdf - 1.0).abs() > 1e-9 {
                return Err(format!(
                    "histogram for '{name}.{column}' must end at cumulative fraction 1"
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{build_histogram, merge_histograms, JoinKey, TableStats};
    use serde_json::json;

    fn catalog() -> Catalog {
        let hist = build_histogram(&(0..1000).map(f64::from).collect::<Vec<_>>(), 10).unwrap();
        let skew = std::iter::repeat_n(1.0, 900)
            .chain((10..110).map(f64::from))
            .collect::<Vec<_>>();
        let skew_hist = build_histogram(&skew, 5).unwrap();
        let mut users = BTreeMap::new();
        users.insert(
            "id".into(),
            ColumnStats {
                distinct: 1000.0,
                null_fraction: 0.0,
                histogram: vec![],
            },
        );
        users.insert(
            "age".into(),
            ColumnStats {
                distinct: 1000.0,
                null_fraction: 0.0,
                histogram: hist,
            },
        );
        users.insert(
            "skew".into(),
            ColumnStats {
                distinct: 101.0,
                null_fraction: 0.0,
                histogram: skew_hist,
            },
        );
        let mut orders = BTreeMap::new();
        orders.insert(
            "user_id".into(),
            ColumnStats {
                distinct: 500.0,
                null_fraction: 0.02,
                histogram: vec![],
            },
        );
        Catalog {
            tables: BTreeMap::from([
                (
                    "users".into(),
                    TableStats {
                        rows: 1000.0,
                        columns: users,
                    },
                ),
                (
                    "orders".into(),
                    TableStats {
                        rows: 2000.0,
                        columns: orders,
                    },
                ),
            ]),
        }
    }

    fn scan(id: &str, table: &str, alias: &str) -> LogicalPlan {
        LogicalPlan::Scan {
            id: id.into(),
            table: table.into(),
            alias: Some(alias.into()),
        }
    }

    #[test]
    fn typed_plan_emits_postorder_estimates_for_filters_joins_and_groups() {
        let plan = LogicalPlan::GroupBy {
            id: "group".into(),
            input: Box::new(LogicalPlan::Join {
                id: "join".into(),
                left: Box::new(LogicalPlan::Filter {
                    id: "filter".into(),
                    input: Box::new(scan("users_scan", "users", "u")),
                    predicate: Predicate::Range {
                        column: "u.age".into(),
                        lower: None,
                        upper: Some(199.0),
                        include_lower: true,
                        include_upper: true,
                    },
                }),
                right: Box::new(scan("orders_scan", "orders", "o")),
                keys: vec![JoinKey {
                    left: "u.id".into(),
                    right: "o.user_id".into(),
                }],
            }),
            columns: vec!["u.age".into()],
        };
        let result = estimate_plan(&plan, &catalog()).unwrap();
        assert_eq!(
            result
                .operators
                .iter()
                .map(|op| op.id.as_str())
                .collect::<Vec<_>>(),
            ["users_scan", "filter", "orders_scan", "join", "group"]
        );
        assert!(result
            .operators
            .iter()
            .all(|op| op.estimated_rows.is_finite() && op.estimated_rows >= 0.0));
        assert!(result.estimated_rows <= result.operators[3].estimated_rows);
    }

    #[test]
    fn uniform_range_and_skewed_equality_match_generated_cardinalities() {
        let cat = catalog();
        let uniform = LogicalPlan::Filter {
            id: "uniform_range".into(),
            input: Box::new(scan("s", "users", "u")),
            predicate: Predicate::Range {
                column: "u.age".into(),
                lower: Some(0.0),
                upper: Some(199.0),
                include_lower: true,
                include_upper: true,
            },
        };
        let uniform_rows = estimate_plan(&uniform, &cat).unwrap().estimated_rows;
        assert!((uniform_rows - 200.0).abs() < 5.0, "{uniform_rows}");

        let skewed = LogicalPlan::Filter {
            id: "skew_equality".into(),
            input: Box::new(scan("s2", "users", "u")),
            predicate: Predicate::Eq {
                column: "u.skew".into(),
                value: Scalar::Number(1.0),
            },
        };
        let skew_rows = estimate_plan(&skewed, &cat).unwrap().estimated_rows;
        assert!((skew_rows - 900.0).abs() < 1e-6, "{skew_rows}");
    }

    #[test]
    fn missing_statistics_are_visible_and_estimates_are_bounded() {
        let plan = LogicalPlan::Filter {
            id: "unknown_filter".into(),
            input: Box::new(scan("s", "users", "u")),
            predicate: Predicate::Eq {
                column: "u.missing".into(),
                value: Scalar::Number(3.0),
            },
        };
        let result = estimate_plan(&plan, &catalog()).unwrap();
        let filter = result.operators.last().unwrap();
        assert_eq!(result.estimated_rows, 100.0);
        assert_eq!(filter.confidence.level, "medium");
        assert!(!filter.diagnostics.is_empty());
    }

    #[test]
    fn conjunctions_condition_repeated_columns_and_null_literals_match_sql_semantics() {
        let repeated = LogicalPlan::Filter {
            id: "same_value_twice".into(),
            input: Box::new(scan("s", "users", "u")),
            predicate: Predicate::And {
                terms: vec![
                    Predicate::Eq {
                        column: "u.skew".into(),
                        value: Scalar::Number(1.0),
                    },
                    Predicate::Eq {
                        column: "u.skew".into(),
                        value: Scalar::Number(1.0),
                    },
                ],
            },
        };
        assert_eq!(
            estimate_plan(&repeated, &catalog()).unwrap().estimated_rows,
            900.0
        );

        let contradictory = LogicalPlan::Filter {
            id: "different_values".into(),
            input: Box::new(scan("s2", "users", "u")),
            predicate: Predicate::And {
                terms: vec![
                    Predicate::Eq {
                        column: "u.skew".into(),
                        value: Scalar::Number(1.0),
                    },
                    Predicate::Eq {
                        column: "u.skew".into(),
                        value: Scalar::Number(2.0),
                    },
                ],
            },
        };
        assert_eq!(
            estimate_plan(&contradictory, &catalog())
                .unwrap()
                .estimated_rows,
            0.0
        );

        let null_equality = LogicalPlan::Filter {
            id: "null_equality".into(),
            input: Box::new(scan("s3", "users", "u")),
            predicate: Predicate::Eq {
                column: "u.id".into(),
                value: Scalar::Null(None),
            },
        };
        assert_eq!(
            estimate_plan(&null_equality, &catalog())
                .unwrap()
                .estimated_rows,
            0.0
        );

        let impossible_range = LogicalPlan::Filter {
            id: "disjoint_range".into(),
            input: Box::new(scan("s4", "users", "u")),
            predicate: Predicate::And {
                terms: vec![
                    Predicate::Range {
                        column: "u.age".into(),
                        lower: None,
                        upper: Some(199.0),
                        include_lower: true,
                        include_upper: true,
                    },
                    Predicate::Eq {
                        column: "u.age".into(),
                        value: Scalar::Number(800.0),
                    },
                ],
            },
        };
        assert_eq!(
            estimate_plan(&impossible_range, &catalog())
                .unwrap()
                .estimated_rows,
            0.0
        );

        let narrowed_range = LogicalPlan::Filter {
            id: "narrowed_range".into(),
            input: Box::new(scan("s5", "users", "u")),
            predicate: Predicate::And {
                terms: vec![
                    Predicate::Range {
                        column: "u.age".into(),
                        lower: None,
                        upper: Some(199.0),
                        include_lower: true,
                        include_upper: true,
                    },
                    Predicate::Range {
                        column: "u.age".into(),
                        lower: None,
                        upper: Some(99.0),
                        include_lower: true,
                        include_upper: true,
                    },
                ],
            },
        };
        assert_eq!(
            estimate_plan(&narrowed_range, &catalog())
                .unwrap()
                .estimated_rows,
            100.0
        );
    }

    #[test]
    fn cli_plan_shape_deserializes_and_rejects_invalid_ranges() {
        let plan: LogicalPlan = serde_json::from_value(json!({
            "operator":"filter", "id":"f", "input":{"operator":"scan","id":"s","table":"users","alias":"u"},
            "predicate":{"predicate":"and","terms":[
                {"predicate":"eq","column":"u.id","value":1},
                {"predicate":"range","column":"u.age","lower":2,"upper":4}
            ]}
        })).unwrap();
        assert!(estimate_plan(&plan, &catalog()).is_ok());
        let invalid = LogicalPlan::Filter {
            id: "bad".into(),
            input: Box::new(scan("scan", "users", "u")),
            predicate: Predicate::Range {
                column: "u.age".into(),
                lower: Some(f64::NAN),
                upper: None,
                include_lower: true,
                include_upper: false,
            },
        };
        assert!(estimate_plan(&invalid, &catalog()).is_err());
    }

    #[test]
    fn bounded_histogram_merge_is_stable() {
        let left = build_histogram(&[1.0, 1.0, 2.0, 3.0], 3).unwrap();
        let right = build_histogram(&[2.0, 4.0], 2).unwrap();
        let merged = merge_histograms(&[(&left, 4.0), (&right, 2.0)], 3).unwrap();
        assert!(merged.len() <= 3);
        assert_eq!(merged.last().unwrap().cumulative_fraction, 1.0);
        assert_eq!(
            merged,
            merge_histograms(&[(&left, 4.0), (&right, 2.0)], 3).unwrap()
        );
    }
}
