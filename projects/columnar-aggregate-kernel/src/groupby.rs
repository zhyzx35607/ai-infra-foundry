use crate::data::{Batch, Column, ScalarValue};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::error::Error;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupByStrategy {
    Hash,
    Sort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggregateKind {
    CountRows,
    Count,
    Sum,
    Min,
    Max,
    Mean,
    DistinctCount,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AggregateSpec {
    pub kind: AggregateKind,
    pub column: Option<usize>,
}

impl AggregateSpec {
    pub const fn count_rows() -> Self {
        Self {
            kind: AggregateKind::CountRows,
            column: None,
        }
    }

    pub const fn count(column: usize) -> Self {
        Self {
            kind: AggregateKind::Count,
            column: Some(column),
        }
    }

    pub const fn sum(column: usize) -> Self {
        Self {
            kind: AggregateKind::Sum,
            column: Some(column),
        }
    }

    pub const fn min(column: usize) -> Self {
        Self {
            kind: AggregateKind::Min,
            column: Some(column),
        }
    }

    pub const fn max(column: usize) -> Self {
        Self {
            kind: AggregateKind::Max,
            column: Some(column),
        }
    }

    pub const fn mean(column: usize) -> Self {
        Self {
            kind: AggregateKind::Mean,
            column: Some(column),
        }
    }

    pub const fn distinct_count(column: usize) -> Self {
        Self {
            kind: AggregateKind::DistinctCount,
            column: Some(column),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupByOptions {
    pub strategy: GroupByStrategy,
    /// Reject batches larger than this row count before allocating sort state.
    pub max_rows: Option<usize>,
    /// Reject input before creating more than this many groups.
    pub max_groups: Option<usize>,
    /// Reject input before retaining more than this many distinct (group, aggregate, value) entries.
    pub max_distinct_values: Option<usize>,
}

impl Default for GroupByOptions {
    fn default() -> Self {
        Self {
            strategy: GroupByStrategy::Hash,
            max_rows: None,
            max_groups: None,
            max_distinct_values: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FloatResult(u64);

impl FloatResult {
    fn new(value: f64) -> Self {
        Self(canonical_float(value).to_bits())
    }

    pub fn get(self) -> f64 {
        f64::from_bits(self.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum AggregateValue {
    CountRows(u64),
    Count(u64),
    IntegerSum(Option<i128>),
    FloatSum(Option<FloatResult>),
    Mean(Option<FloatResult>),
    Min(Option<ScalarValue>),
    Max(Option<ScalarValue>),
    DistinctCount(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupByResult {
    pub groups: Vec<Vec<Option<ScalarValue>>>,
    pub aggregates: Vec<Vec<AggregateValue>>,
    pub serialized_keys: Vec<Vec<u8>>,
    pub stats: KernelStats,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KernelStats {
    pub input_rows: usize,
    pub groups: usize,
    /// Number of distinct serialized keys that shared a stable 64-bit hash bucket.
    pub collisions: usize,
    /// Number of retained distinct aggregate entries across all groups and aggregate slots.
    pub distinct_values: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupByError {
    InvalidColumn { column: usize, column_count: usize },
    MissingAggregateColumn { kind: AggregateKind },
    UnexpectedAggregateColumn { kind: AggregateKind },
    NonNumericAggregate { kind: AggregateKind, column: usize },
    RowLimitExceeded { limit: usize, actual: usize },
    GroupLimitExceeded { limit: usize },
    DistinctLimitExceeded { limit: usize },
    ArithmeticOverflow { kind: AggregateKind },
}

impl fmt::Display for GroupByError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidColumn {
                column,
                column_count,
            } => write!(
                f,
                "column {column} is out of range (batch has {column_count} columns)"
            ),
            Self::MissingAggregateColumn { kind } => {
                write!(f, "aggregate {kind:?} requires an input column")
            }
            Self::UnexpectedAggregateColumn { kind } => {
                write!(f, "aggregate {kind:?} does not accept an input column")
            }
            Self::NonNumericAggregate { kind, column } => {
                write!(
                    f,
                    "aggregate {kind:?} requires a numeric column, got column {column}"
                )
            }
            Self::RowLimitExceeded { limit, actual } => {
                write!(f, "batch has {actual} rows; row limit is {limit}")
            }
            Self::GroupLimitExceeded { limit } => {
                write!(f, "group limit of {limit} exceeded")
            }
            Self::DistinctLimitExceeded { limit } => {
                write!(f, "distinct-value limit of {limit} exceeded")
            }
            Self::ArithmeticOverflow { kind } => {
                write!(f, "integer overflow while computing {kind:?}")
            }
        }
    }
}

impl Error for GroupByError {}

/// Execute a grouped aggregation with the selected hash or sort-assisted strategy.
/// Null key values form one group; all value aggregates ignore null inputs.
pub fn execute(
    batch: &Batch,
    key_columns: &[usize],
    specs: &[AggregateSpec],
    options: GroupByOptions,
) -> Result<GroupByResult, GroupByError> {
    ensure_row_capacity(batch.row_count(), options.max_rows)?;
    let plan = validate_plan(batch, key_columns, specs)?;
    match options.strategy {
        GroupByStrategy::Hash => execute_hash(batch, key_columns, specs, options, &plan),
        GroupByStrategy::Sort => execute_sort(batch, key_columns, specs, options, &plan),
    }
}

/// A row-at-a-time reference evaluator using an ordered tree map for grouping.
pub fn scalar_reference(
    batch: &Batch,
    key_columns: &[usize],
    specs: &[AggregateSpec],
    options: GroupByOptions,
) -> Result<GroupByResult, GroupByError> {
    ensure_row_capacity(batch.row_count(), options.max_rows)?;
    let plan = validate_plan(batch, key_columns, specs)?;
    let mut groups: BTreeMap<Vec<u8>, ReferenceGroup> = BTreeMap::new();
    let mut distinct_values = 0;

    if key_columns.is_empty() && batch.row_count() == 0 {
        groups.insert(
            encode_key(&[]),
            ReferenceGroup::new(Vec::new(), specs, &plan),
        );
    }

    for row in 0..batch.row_count() {
        let key_values = read_key(batch, key_columns, row);
        let key_bytes = encode_key(&key_values);
        if !groups.contains_key(&key_bytes) {
            ensure_group_capacity(groups.len(), options.max_groups)?;
            groups.insert(
                key_bytes.clone(),
                ReferenceGroup::new(key_values, specs, &plan),
            );
        }
        let aggregate_inputs = read_aggregate_inputs(batch, specs, row);
        let accumulator = groups
            .get_mut(&key_bytes)
            .expect("group was inserted above");
        update_reference_group(
            accumulator,
            &aggregate_inputs,
            specs,
            &mut distinct_values,
            options.max_distinct_values,
        )?;
    }

    let mut result_groups = Vec::with_capacity(groups.len());
    let mut serialized_keys = Vec::with_capacity(groups.len());
    let mut aggregates = Vec::with_capacity(groups.len());
    for (serialized, group) in groups {
        serialized_keys.push(serialized);
        result_groups.push(group.key_values);
        aggregates.push(group.aggregates.into_iter().map(finish_reference).collect());
    }
    Ok(GroupByResult {
        stats: KernelStats {
            input_rows: batch.row_count(),
            groups: result_groups.len(),
            collisions: 0,
            distinct_values,
        },
        groups: result_groups,
        aggregates,
        serialized_keys,
    })
}

fn execute_hash(
    batch: &Batch,
    key_columns: &[usize],
    specs: &[AggregateSpec],
    options: GroupByOptions,
    plan: &ValidatedPlan<'_>,
) -> Result<GroupByResult, GroupByError> {
    let mut groups = HashMap::<Vec<u8>, GroupAccumulator>::new();
    let mut stable_hashes = HashSet::<u64>::new();
    let mut collisions = 0usize;
    let mut distinct_values = 0;

    if key_columns.is_empty() && batch.row_count() == 0 {
        ensure_group_capacity(0, options.max_groups)?;
        let bytes = encode_key(&[]);
        groups.insert(
            bytes,
            GroupAccumulator::new(Vec::new(), specs, &plan.aggregate_types),
        );
    }

    let mut key_bytes = Vec::with_capacity(4 + key_columns.len() * 9);
    for row in 0..batch.row_count() {
        append_batch_key(batch, key_columns, row, &mut key_bytes);
        let group_count = groups.len();
        let accumulator = if let Some(accumulator) = groups.get_mut(key_bytes.as_slice()) {
            accumulator
        } else {
            ensure_group_capacity(group_count, options.max_groups)?;
            if !stable_hashes.insert(stable_hash(&key_bytes)) {
                collisions += 1;
            }
            groups.insert(
                key_bytes.clone(),
                GroupAccumulator::new(
                    read_key(batch, key_columns, row),
                    specs,
                    &plan.aggregate_types,
                ),
            );
            groups
                .get_mut(key_bytes.as_slice())
                .expect("group was inserted above")
        };
        update_group(
            accumulator,
            batch,
            row,
            specs,
            &mut distinct_values,
            options.max_distinct_values,
        )?;
    }

    let mut ordered: Vec<_> = groups.into_iter().collect();
    ordered.sort_by(|left, right| left.0.cmp(&right.0));
    let mut result = result_from_pairs(ordered, batch.row_count(), collisions, distinct_values);
    result.stats.collisions = collisions;
    Ok(result)
}

fn execute_sort(
    batch: &Batch,
    key_columns: &[usize],
    specs: &[AggregateSpec],
    options: GroupByOptions,
    plan: &ValidatedPlan<'_>,
) -> Result<GroupByResult, GroupByError> {
    let mut row_order: Vec<usize> = (0..batch.row_count()).collect();
    row_order.sort_by(|left, right| {
        compare_batch_keys(batch, key_columns, *left, *right).then(left.cmp(right))
    });

    let mut groups = Vec::<(Vec<u8>, GroupAccumulator)>::new();
    let mut distinct_values = 0;

    if key_columns.is_empty() && row_order.is_empty() {
        ensure_group_capacity(0, options.max_groups)?;
        let bytes = encode_key(&[]);
        groups.push((
            bytes,
            GroupAccumulator::new(Vec::new(), specs, &plan.aggregate_types),
        ));
    }

    for row in row_order {
        let key_bytes = encode_batch_key(batch, key_columns, row);
        if groups
            .last()
            .is_none_or(|(previous, _)| previous != &key_bytes)
        {
            ensure_group_capacity(groups.len(), options.max_groups)?;
            groups.push((
                key_bytes.clone(),
                GroupAccumulator::new(
                    read_key(batch, key_columns, row),
                    specs,
                    &plan.aggregate_types,
                ),
            ));
        }
        update_group(
            &mut groups.last_mut().expect("sort path created a group").1,
            batch,
            row,
            specs,
            &mut distinct_values,
            options.max_distinct_values,
        )?;
    }

    Ok(result_from_pairs(
        groups,
        batch.row_count(),
        0,
        distinct_values,
    ))
}

struct ValidatedPlan<'a> {
    aggregate_types: Vec<Option<ColumnType>>,
    _columns: Vec<&'a Column>,
}

#[derive(Clone, Copy)]
enum ColumnType {
    Integer,
    Float,
    Utf8,
}

fn validate_plan<'a>(
    batch: &'a Batch,
    key_columns: &[usize],
    specs: &[AggregateSpec],
) -> Result<ValidatedPlan<'a>, GroupByError> {
    let column_count = batch.columns().len();
    let mut columns = Vec::with_capacity(key_columns.len() + specs.len());
    for &column in key_columns {
        columns.push(batch.column(column).ok_or(GroupByError::InvalidColumn {
            column,
            column_count,
        })?);
    }

    let mut aggregate_types = Vec::with_capacity(specs.len());
    for spec in specs {
        match (spec.kind, spec.column) {
            (AggregateKind::CountRows, None) => aggregate_types.push(None),
            (AggregateKind::CountRows, Some(_)) => {
                return Err(GroupByError::UnexpectedAggregateColumn { kind: spec.kind })
            }
            (_, None) => return Err(GroupByError::MissingAggregateColumn { kind: spec.kind }),
            (kind, Some(column)) => {
                let input = batch.column(column).ok_or(GroupByError::InvalidColumn {
                    column,
                    column_count,
                })?;
                let column_type = match input {
                    Column::Int64(_) => ColumnType::Integer,
                    Column::Float64(_) => ColumnType::Float,
                    Column::Utf8(_) => ColumnType::Utf8,
                };
                if matches!(kind, AggregateKind::Sum | AggregateKind::Mean)
                    && !matches!(column_type, ColumnType::Integer | ColumnType::Float)
                {
                    return Err(GroupByError::NonNumericAggregate { kind, column });
                }
                aggregate_types.push(Some(column_type));
                columns.push(input);
            }
        }
    }
    Ok(ValidatedPlan {
        aggregate_types,
        _columns: columns,
    })
}

struct GroupAccumulator {
    key_values: Vec<Option<ScalarValue>>,
    aggregates: Vec<AggregateState>,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum DistinctValue {
    Int64(i64),
    Float64(u64),
    Utf8Index(u32),
    Utf8Value(String),
}

impl GroupAccumulator {
    fn new(
        key_values: Vec<Option<ScalarValue>>,
        specs: &[AggregateSpec],
        column_types: &[Option<ColumnType>],
    ) -> Self {
        let aggregates = specs
            .iter()
            .zip(column_types)
            .map(|(spec, column_type)| match spec.kind {
                AggregateKind::CountRows => AggregateState::CountRows(0),
                AggregateKind::Count => AggregateState::Count(0),
                AggregateKind::Sum => match column_type.expect("validated aggregate column") {
                    ColumnType::Integer => AggregateState::IntegerSum { sum: 0, count: 0 },
                    ColumnType::Float => AggregateState::FloatSum { sum: 0.0, count: 0 },
                    ColumnType::Utf8 => unreachable!("non-numeric sum was rejected"),
                },
                AggregateKind::Mean => match column_type.expect("validated aggregate column") {
                    ColumnType::Integer => AggregateState::MeanInteger { sum: 0, count: 0 },
                    ColumnType::Float => AggregateState::MeanFloat { sum: 0.0, count: 0 },
                    ColumnType::Utf8 => unreachable!("non-numeric mean was rejected"),
                },
                AggregateKind::Min => AggregateState::Min(None),
                AggregateKind::Max => AggregateState::Max(None),
                AggregateKind::DistinctCount => {
                    AggregateState::Distinct(DistinctAccumulator::Empty)
                }
            })
            .collect();
        Self {
            key_values,
            aggregates,
        }
    }
}

enum AggregateState {
    CountRows(u64),
    Count(u64),
    IntegerSum { sum: i128, count: u64 },
    FloatSum { sum: f64, count: u64 },
    MeanInteger { sum: i128, count: u64 },
    MeanFloat { sum: f64, count: u64 },
    Min(Option<ScalarValue>),
    Max(Option<ScalarValue>),
    Distinct(DistinctAccumulator),
}

enum DistinctAccumulator {
    Empty,
    One(DistinctValue),
    Many(HashSet<DistinctValue>),
}

impl DistinctAccumulator {
    fn insert(&mut self, value: DistinctValue) -> bool {
        match std::mem::replace(self, Self::Empty) {
            Self::Empty => {
                *self = Self::One(value);
                true
            }
            Self::One(previous) if previous == value => {
                *self = Self::One(previous);
                false
            }
            Self::One(previous) => {
                let mut values = HashSet::with_capacity(4);
                values.insert(previous);
                values.insert(value);
                *self = Self::Many(values);
                true
            }
            Self::Many(mut values) => {
                let inserted = values.insert(value);
                *self = Self::Many(values);
                inserted
            }
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::One(_) => 1,
            Self::Many(values) => values.len(),
        }
    }
}

struct ReferenceGroup {
    key_values: Vec<Option<ScalarValue>>,
    aggregates: Vec<ReferenceState>,
}

impl ReferenceGroup {
    fn new(
        key_values: Vec<Option<ScalarValue>>,
        specs: &[AggregateSpec],
        plan: &ValidatedPlan<'_>,
    ) -> Self {
        let aggregates = specs
            .iter()
            .zip(&plan.aggregate_types)
            .map(|(spec, column_type)| match spec.kind {
                AggregateKind::CountRows => ReferenceState::Rows(0),
                AggregateKind::Count => ReferenceState::Values(0),
                AggregateKind::Sum => match column_type.expect("validated aggregate column") {
                    ColumnType::Integer => ReferenceState::IntegerSum { sum: 0, count: 0 },
                    ColumnType::Float => ReferenceState::FloatSum { sum: 0.0, count: 0 },
                    ColumnType::Utf8 => unreachable!("non-numeric sum was rejected"),
                },
                AggregateKind::Mean => match column_type.expect("validated aggregate column") {
                    ColumnType::Integer => ReferenceState::IntegerMean { sum: 0, count: 0 },
                    ColumnType::Float => ReferenceState::FloatMean { sum: 0.0, count: 0 },
                    ColumnType::Utf8 => unreachable!("non-numeric mean was rejected"),
                },
                AggregateKind::Min => ReferenceState::Minimum(None),
                AggregateKind::Max => ReferenceState::Maximum(None),
                AggregateKind::DistinctCount => {
                    ReferenceState::Unique(std::collections::BTreeSet::new())
                }
            })
            .collect();
        Self {
            key_values,
            aggregates,
        }
    }
}

enum ReferenceState {
    Rows(u64),
    Values(u64),
    IntegerSum { sum: i128, count: u64 },
    FloatSum { sum: f64, count: u64 },
    IntegerMean { sum: i128, count: u64 },
    FloatMean { sum: f64, count: u64 },
    Minimum(Option<ScalarValue>),
    Maximum(Option<ScalarValue>),
    Unique(std::collections::BTreeSet<DistinctValue>),
}

fn update_reference_group(
    group: &mut ReferenceGroup,
    values: &[Option<ScalarValue>],
    specs: &[AggregateSpec],
    distinct_values: &mut usize,
    max_distinct_values: Option<usize>,
) -> Result<(), GroupByError> {
    for (slot, (aggregate, spec)) in group.aggregates.iter_mut().zip(specs).enumerate() {
        match (aggregate, spec.kind, values[slot].as_ref()) {
            (ReferenceState::Rows(n), AggregateKind::CountRows, _) => {
                *n = n
                    .checked_add(1)
                    .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
            }
            (ReferenceState::Values(n), AggregateKind::Count, Some(_)) => {
                *n = n
                    .checked_add(1)
                    .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
            }
            (
                ReferenceState::IntegerSum { sum, count },
                AggregateKind::Sum,
                Some(ScalarValue::Int64(value)),
            ) => {
                *sum = sum
                    .checked_add(i128::from(*value))
                    .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
                *count = count
                    .checked_add(1)
                    .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
            }
            (
                ReferenceState::FloatSum { sum, count },
                AggregateKind::Sum,
                Some(ScalarValue::Float64(value)),
            ) => {
                *sum += *value;
                *count = count
                    .checked_add(1)
                    .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
            }
            (
                ReferenceState::IntegerMean { sum, count },
                AggregateKind::Mean,
                Some(ScalarValue::Int64(value)),
            ) => {
                *sum = sum
                    .checked_add(i128::from(*value))
                    .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
                *count = count
                    .checked_add(1)
                    .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
            }
            (
                ReferenceState::FloatMean { sum, count },
                AggregateKind::Mean,
                Some(ScalarValue::Float64(value)),
            ) => {
                *sum += *value;
                *count = count
                    .checked_add(1)
                    .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
            }
            (ReferenceState::Minimum(current), AggregateKind::Min, Some(value)) => {
                if current
                    .as_ref()
                    .is_none_or(|old| compare_scalar(value, old) == Ordering::Less)
                {
                    *current = Some(value.clone());
                }
            }
            (ReferenceState::Maximum(current), AggregateKind::Max, Some(value)) => {
                if current
                    .as_ref()
                    .is_none_or(|old| compare_scalar(value, old) == Ordering::Greater)
                {
                    *current = Some(value.clone());
                }
            }
            (ReferenceState::Unique(values), AggregateKind::DistinctCount, Some(value)) => {
                if values.insert(distinct_value_from_scalar(value)) {
                    record_distinct_value(distinct_values, max_distinct_values)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn finish_reference(state: ReferenceState) -> AggregateValue {
    match state {
        ReferenceState::Rows(n) => AggregateValue::CountRows(n),
        ReferenceState::Values(n) => AggregateValue::Count(n),
        ReferenceState::IntegerSum { sum, count } => {
            AggregateValue::IntegerSum((count != 0).then_some(sum))
        }
        ReferenceState::FloatSum { sum, count } => {
            AggregateValue::FloatSum((count != 0).then(|| FloatResult::new(sum)))
        }
        ReferenceState::IntegerMean { sum, count } => {
            AggregateValue::Mean((count != 0).then(|| FloatResult::new(sum as f64 / count as f64)))
        }
        ReferenceState::FloatMean { sum, count } => {
            AggregateValue::Mean((count != 0).then(|| FloatResult::new(sum / count as f64)))
        }
        ReferenceState::Minimum(value) => AggregateValue::Min(value),
        ReferenceState::Maximum(value) => AggregateValue::Max(value),
        ReferenceState::Unique(values) => AggregateValue::DistinctCount(values.len() as u64),
    }
}

fn update_group(
    group: &mut GroupAccumulator,
    batch: &Batch,
    row: usize,
    specs: &[AggregateSpec],
    distinct_values: &mut usize,
    max_distinct_values: Option<usize>,
) -> Result<(), GroupByError> {
    for (state, spec) in group.aggregates.iter_mut().zip(specs) {
        let input = spec.column.and_then(|column| batch.column(column));
        let valid = input.is_some_and(|column| column.is_valid(row));
        match (state, spec.kind, input) {
            (AggregateState::CountRows(count), AggregateKind::CountRows, _) => {
                *count = count
                    .checked_add(1)
                    .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
            }
            (AggregateState::Count(count), AggregateKind::Count, _) if valid => {
                *count = count
                    .checked_add(1)
                    .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
            }
            (
                AggregateState::IntegerSum { sum, count },
                AggregateKind::Sum,
                Some(Column::Int64(column)),
            ) => {
                if let Some(value) = column.get(row) {
                    *sum = sum
                        .checked_add(i128::from(value))
                        .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
                    *count = count
                        .checked_add(1)
                        .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
                }
            }
            (
                AggregateState::FloatSum { sum, count },
                AggregateKind::Sum,
                Some(Column::Float64(column)),
            ) => {
                if let Some(value) = column.get(row) {
                    *sum += value;
                    *count = count
                        .checked_add(1)
                        .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
                }
            }
            (
                AggregateState::MeanInteger { sum, count },
                AggregateKind::Mean,
                Some(Column::Int64(column)),
            ) => {
                if let Some(value) = column.get(row) {
                    *sum = sum
                        .checked_add(i128::from(value))
                        .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
                    *count = count
                        .checked_add(1)
                        .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
                }
            }
            (
                AggregateState::MeanFloat { sum, count },
                AggregateKind::Mean,
                Some(Column::Float64(column)),
            ) => {
                if let Some(value) = column.get(row) {
                    *sum += value;
                    *count = count
                        .checked_add(1)
                        .ok_or(GroupByError::ArithmeticOverflow { kind: spec.kind })?;
                }
            }
            (AggregateState::Min(minimum), AggregateKind::Min, Some(column)) if valid => {
                if minimum.as_ref().is_none_or(|current| {
                    compare_column_value(column, row, current) == Ordering::Less
                }) {
                    *minimum = column.value(row);
                }
            }
            (AggregateState::Max(maximum), AggregateKind::Max, Some(column)) if valid => {
                if maximum.as_ref().is_none_or(|current| {
                    compare_column_value(column, row, current) == Ordering::Greater
                }) {
                    *maximum = column.value(row);
                }
            }
            (AggregateState::Distinct(set), AggregateKind::DistinctCount, Some(column))
                if valid =>
            {
                let value = distinct_value_from_column(column, row)
                    .expect("validity checked before distinct encoding");
                if set.insert(value) {
                    record_distinct_value(distinct_values, max_distinct_values)?;
                }
            }
            // Nulls are ignored by all value aggregates. A well-validated batch cannot reach
            // another mismatched state/value combination.
            _ => {}
        }
    }
    Ok(())
}

fn record_distinct_value(
    distinct_values: &mut usize,
    limit: Option<usize>,
) -> Result<(), GroupByError> {
    if let Some(limit) = limit {
        if *distinct_values >= limit {
            return Err(GroupByError::DistinctLimitExceeded { limit });
        }
    }
    *distinct_values = distinct_values
        .checked_add(1)
        .ok_or(GroupByError::ArithmeticOverflow {
            kind: AggregateKind::DistinctCount,
        })?;
    Ok(())
}

fn compare_column_value(column: &Column, row: usize, current: &ScalarValue) -> Ordering {
    match (column, current) {
        (Column::Int64(column), ScalarValue::Int64(current)) => column
            .get(row)
            .expect("validity checked before comparison")
            .cmp(current),
        (Column::Float64(column), ScalarValue::Float64(current)) => {
            canonical_float(column.get(row).expect("validity checked before comparison"))
                .total_cmp(&canonical_float(*current))
        }
        (Column::Utf8(column), ScalarValue::Utf8(current)) => column
            .get(row)
            .expect("validity checked before comparison")
            .cmp(current),
        _ => Ordering::Equal,
    }
}

fn read_key(batch: &Batch, key_columns: &[usize], row: usize) -> Vec<Option<ScalarValue>> {
    key_columns
        .iter()
        .map(|&column| batch.column(column).and_then(|values| values.value(row)))
        .collect()
}

fn encode_batch_key(batch: &Batch, key_columns: &[usize], row: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + key_columns.len() * 9);
    append_batch_key(batch, key_columns, row, &mut out);
    out
}

fn append_batch_key(batch: &Batch, key_columns: &[usize], row: usize, out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(&(key_columns.len() as u32).to_be_bytes());
    for &column in key_columns {
        encode_column_value_into(
            batch
                .column(column)
                .expect("key columns validated before execution"),
            row,
            out,
        );
    }
}

fn compare_batch_keys(
    batch: &Batch,
    key_columns: &[usize],
    left_row: usize,
    right_row: usize,
) -> Ordering {
    for &column in key_columns {
        let column = batch
            .column(column)
            .expect("key columns validated before execution");
        let ordering = compare_column_rows(column, left_row, right_row);
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    Ordering::Equal
}

fn compare_column_rows(column: &Column, left_row: usize, right_row: usize) -> Ordering {
    match (column.is_valid(left_row), column.is_valid(right_row)) {
        (false, false) => Ordering::Equal,
        (false, true) => Ordering::Less,
        (true, false) => Ordering::Greater,
        (true, true) => match column {
            Column::Int64(column) => column
                .get(left_row)
                .expect("validity checked")
                .cmp(&column.get(right_row).expect("validity checked")),
            Column::Float64(column) => {
                canonical_float(column.get(left_row).expect("validity checked")).total_cmp(
                    &canonical_float(column.get(right_row).expect("validity checked")),
                )
            }
            Column::Utf8(column) => {
                let left = column.get(left_row).expect("validity checked");
                let right = column.get(right_row).expect("validity checked");
                left.len().cmp(&right.len()).then(left.cmp(right))
            }
        },
    }
}

fn distinct_value_from_scalar(value: &ScalarValue) -> DistinctValue {
    match value {
        ScalarValue::Int64(value) => DistinctValue::Int64(*value),
        ScalarValue::Float64(value) => DistinctValue::Float64(canonical_float(*value).to_bits()),
        ScalarValue::Utf8(value) => DistinctValue::Utf8Value(value.clone()),
    }
}

fn distinct_value_from_column(column: &Column, row: usize) -> Option<DistinctValue> {
    match column {
        Column::Int64(column) => column.get(row).map(DistinctValue::Int64),
        Column::Float64(column) => column
            .get(row)
            .map(|value| DistinctValue::Float64(canonical_float(value).to_bits())),
        Column::Utf8(column) => column.distinct_index(row).map(DistinctValue::Utf8Index),
    }
}

fn encode_column_value_into(column: &Column, row: usize, out: &mut Vec<u8>) {
    match column {
        Column::Int64(column) => match column.get(row) {
            Some(value) => encode_int64_into(value, out),
            None => out.push(0),
        },
        Column::Float64(column) => match column.get(row) {
            Some(value) => encode_float64_into(value, out),
            None => out.push(0),
        },
        Column::Utf8(column) => match column.get(row) {
            Some(value) => encode_utf8_into(value, out),
            None => out.push(0),
        },
    }
}

fn read_aggregate_inputs(
    batch: &Batch,
    specs: &[AggregateSpec],
    row: usize,
) -> Vec<Option<ScalarValue>> {
    specs
        .iter()
        .map(|spec| {
            spec.column
                .and_then(|column| batch.column(column))
                .and_then(|values| values.value(row))
        })
        .collect()
}

fn ensure_group_capacity(current: usize, limit: Option<usize>) -> Result<(), GroupByError> {
    if let Some(limit) = limit {
        if current >= limit {
            return Err(GroupByError::GroupLimitExceeded { limit });
        }
    }
    Ok(())
}

fn ensure_row_capacity(actual: usize, limit: Option<usize>) -> Result<(), GroupByError> {
    if let Some(limit) = limit {
        if actual > limit {
            return Err(GroupByError::RowLimitExceeded { limit, actual });
        }
    }
    Ok(())
}

fn result_from_pairs(
    groups: Vec<(Vec<u8>, GroupAccumulator)>,
    input_rows: usize,
    collisions: usize,
    distinct_values: usize,
) -> GroupByResult {
    let mut keys = Vec::with_capacity(groups.len());
    let mut serialized_keys = Vec::with_capacity(groups.len());
    let mut aggregates = Vec::with_capacity(groups.len());
    for (serialized, group) in groups {
        serialized_keys.push(serialized);
        keys.push(group.key_values);
        aggregates.push(group.aggregates.into_iter().map(finish_aggregate).collect());
    }
    GroupByResult {
        stats: KernelStats {
            input_rows,
            groups: keys.len(),
            collisions,
            distinct_values,
        },
        groups: keys,
        aggregates,
        serialized_keys,
    }
}

fn finish_aggregate(state: AggregateState) -> AggregateValue {
    match state {
        AggregateState::CountRows(count) => AggregateValue::CountRows(count),
        AggregateState::Count(count) => AggregateValue::Count(count),
        AggregateState::IntegerSum { sum, count } => {
            AggregateValue::IntegerSum((count != 0).then_some(sum))
        }
        AggregateState::FloatSum { sum, count } => {
            AggregateValue::FloatSum((count != 0).then(|| FloatResult::new(sum)))
        }
        AggregateState::MeanInteger { sum, count } => AggregateValue::Mean(if count == 0 {
            None
        } else {
            Some(FloatResult::new(sum as f64 / count as f64))
        }),
        AggregateState::MeanFloat { sum, count } => AggregateValue::Mean(if count == 0 {
            None
        } else {
            Some(FloatResult::new(sum / count as f64))
        }),
        AggregateState::Min(value) => AggregateValue::Min(value),
        AggregateState::Max(value) => AggregateValue::Max(value),
        AggregateState::Distinct(values) => AggregateValue::DistinctCount(values.len() as u64),
    }
}

fn compare_scalar(left: &ScalarValue, right: &ScalarValue) -> Ordering {
    match (left, right) {
        (ScalarValue::Int64(left), ScalarValue::Int64(right)) => left.cmp(right),
        (ScalarValue::Float64(left), ScalarValue::Float64(right)) => {
            canonical_float(*left).total_cmp(&canonical_float(*right))
        }
        (ScalarValue::Utf8(left), ScalarValue::Utf8(right)) => left.cmp(right),
        (ScalarValue::Int64(_), _) => Ordering::Less,
        (ScalarValue::Float64(_), ScalarValue::Utf8(_)) => Ordering::Less,
        (ScalarValue::Float64(_), ScalarValue::Int64(_)) => Ordering::Greater,
        (ScalarValue::Utf8(_), _) => Ordering::Greater,
    }
}

fn encode_key(values: &[Option<ScalarValue>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + values.len() * 9);
    out.extend_from_slice(&(values.len() as u32).to_be_bytes());
    for value in values {
        match value {
            None => out.push(0),
            Some(value) => encode_value_into(value, &mut out),
        }
    }
    out
}

fn encode_value_into(value: &ScalarValue, out: &mut Vec<u8>) {
    match value {
        ScalarValue::Int64(value) => encode_int64_into(*value, out),
        ScalarValue::Float64(value) => encode_float64_into(*value, out),
        ScalarValue::Utf8(value) => encode_utf8_into(value, out),
    }
}

fn encode_int64_into(value: i64, out: &mut Vec<u8>) {
    out.push(1);
    let sortable = (value as u64) ^ (1_u64 << 63);
    out.extend_from_slice(&sortable.to_be_bytes());
}

fn encode_float64_into(value: f64, out: &mut Vec<u8>) {
    out.push(2);
    let bits = canonical_float(value).to_bits();
    let sortable = if bits >> 63 == 1 {
        !bits
    } else {
        bits ^ (1_u64 << 63)
    };
    out.extend_from_slice(&sortable.to_be_bytes());
}

fn encode_utf8_into(value: &str, out: &mut Vec<u8>) {
    out.push(3);
    out.extend_from_slice(&(value.len() as u64).to_be_bytes());
    out.extend_from_slice(value.as_bytes());
}

fn canonical_float(value: f64) -> f64 {
    if value.is_nan() {
        f64::from_bits(0x7ff8_0000_0000_0000)
    } else if value == 0.0 {
        0.0
    } else {
        value
    }
}

fn stable_hash(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}
