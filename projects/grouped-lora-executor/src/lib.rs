//! Small, deterministic CPU reference implementation for mixed-adapter LoRA batches.
//!
//! All tensors are row-major FP32 views. The executor groups weighted row selections by
//! adapter, evaluates `x A B` directly, and never constructs an input-by-output delta.

use std::error::Error as StdError;
use std::fmt::{Display, Formatter};
use std::mem::size_of;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    InvalidDimensions(&'static str),
    LengthMismatch { expected: usize, actual: usize },
    NonFiniteValue(&'static str),
    NonFiniteComputation,
    DuplicateAdapterSelection { row: usize, adapter: usize },
    AdapterIndexOutOfRange { row: usize, adapter: usize },
    OutputLengthMismatch { expected: usize, actual: usize },
    ScratchLimitExceeded { needed: usize, limit: usize },
    DenseOracleLimitExceeded { needed: usize, limit: usize },
    AllocationFailed,
}

impl Display for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidDimensions(context) => write!(f, "invalid dimensions: {context}"),
            Self::LengthMismatch { expected, actual } => {
                write!(
                    f,
                    "tensor length mismatch: expected {expected}, got {actual}"
                )
            }
            Self::NonFiniteValue(context) => write!(f, "non-finite value in {context}"),
            Self::NonFiniteComputation => write!(f, "FP32 computation produced a non-finite value"),
            Self::DuplicateAdapterSelection { row, adapter } => {
                write!(f, "row {row} selects adapter {adapter} more than once")
            }
            Self::AdapterIndexOutOfRange { row, adapter } => {
                write!(f, "row {row} selects missing adapter {adapter}")
            }
            Self::OutputLengthMismatch { expected, actual } => {
                write!(
                    f,
                    "output length mismatch: expected {expected}, got {actual}"
                )
            }
            Self::ScratchLimitExceeded { needed, limit } => {
                write!(f, "scratch needs {needed} bytes, limit is {limit}")
            }
            Self::DenseOracleLimitExceeded { needed, limit } => {
                write!(
                    f,
                    "dense oracle needs {needed} scratch bytes, limit is {limit}"
                )
            }
            Self::AllocationFailed => write!(f, "allocation failed"),
        }
    }
}

impl StdError for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Validated row-major FP32 tensor view. Values and shape are checked at construction.
#[derive(Clone, Copy, Debug)]
pub struct MatrixView2<'a> {
    rows: usize,
    cols: usize,
    data: &'a [f32],
}

impl<'a> MatrixView2<'a> {
    pub fn new(rows: usize, cols: usize, data: &'a [f32]) -> Result<Self> {
        if rows == 0 || cols == 0 {
            return Err(Error::InvalidDimensions(
                "matrix dimensions must be nonzero",
            ));
        }
        let expected = rows
            .checked_mul(cols)
            .ok_or(Error::InvalidDimensions("matrix element count overflow"))?;
        if data.len() != expected {
            return Err(Error::LengthMismatch {
                expected,
                actual: data.len(),
            });
        }
        if data.iter().any(|value| !value.is_finite()) {
            return Err(Error::NonFiniteValue("matrix"));
        }
        Ok(Self { rows, cols, data })
    }

    pub fn rows(self) -> usize {
        self.rows
    }

    pub fn cols(self) -> usize {
        self.cols
    }

    pub fn as_slice(self) -> &'a [f32] {
        self.data
    }

    #[inline]
    fn get(self, row: usize, col: usize) -> f32 {
        self.data[row * self.cols + col]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LoraAdapter<'a> {
    /// Input-by-rank factor.
    a: MatrixView2<'a>,
    /// Rank-by-output factor.
    b: MatrixView2<'a>,
    scale: f32,
}

impl<'a> LoraAdapter<'a> {
    pub fn new(a: MatrixView2<'a>, b: MatrixView2<'a>, scale: f32) -> Result<Self> {
        if a.cols != b.rows {
            return Err(Error::InvalidDimensions(
                "LoRA A rank must equal LoRA B rank",
            ));
        }
        if !scale.is_finite() {
            return Err(Error::NonFiniteValue("adapter scale"));
        }
        Ok(Self { a, b, scale })
    }

    pub fn rank(self) -> usize {
        self.a.cols
    }

    pub fn scale(self) -> f32 {
        self.scale
    }
}

#[derive(Debug)]
pub struct AdapterBank<'a> {
    input_dim: usize,
    output_dim: usize,
    adapters: Vec<LoraAdapter<'a>>,
    max_rank: usize,
}

impl<'a> AdapterBank<'a> {
    pub fn new(
        input_dim: usize,
        output_dim: usize,
        adapters: Vec<LoraAdapter<'a>>,
    ) -> Result<Self> {
        if input_dim == 0 || output_dim == 0 {
            return Err(Error::InvalidDimensions("bank dimensions must be nonzero"));
        }
        let mut max_rank = 0;
        for adapter in &adapters {
            if adapter.a.rows != input_dim
                || adapter.b.cols != output_dim
                || adapter.a.cols != adapter.b.rows
            {
                return Err(Error::InvalidDimensions(
                    "adapter factors must match bank input and output dimensions",
                ));
            }
            if !adapter.scale.is_finite() {
                return Err(Error::NonFiniteValue("adapter scale"));
            }
            max_rank = max_rank.max(adapter.a.cols);
        }
        Ok(Self {
            input_dim,
            output_dim,
            adapters,
            max_rank,
        })
    }

    pub fn len(&self) -> usize {
        self.adapters.len()
    }

    pub fn is_empty(&self) -> bool {
        self.adapters.is_empty()
    }

    pub fn max_rank(&self) -> usize {
        self.max_rank
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeightedAdapter {
    pub index: usize,
    pub weight: f32,
}

#[derive(Clone, Debug)]
pub struct SelectionBatch {
    rows: Vec<Vec<WeightedAdapter>>,
    selection_count: usize,
}

impl SelectionBatch {
    /// Each row may select zero or more distinct adapters. Weights need not sum to one.
    pub fn new(rows: Vec<Vec<WeightedAdapter>>) -> Result<Self> {
        if rows.is_empty() {
            return Err(Error::InvalidDimensions(
                "selection batch must have at least one row",
            ));
        }
        let mut selection_count = 0usize;
        for (row_index, row) in rows.iter().enumerate() {
            selection_count = selection_count
                .checked_add(row.len())
                .ok_or(Error::InvalidDimensions("selection count overflow"))?;
            for (entry_index, entry) in row.iter().enumerate() {
                if !entry.weight.is_finite() {
                    return Err(Error::NonFiniteValue("adapter selection weight"));
                }
                if row[..entry_index]
                    .iter()
                    .any(|previous| previous.index == entry.index)
                {
                    return Err(Error::DuplicateAdapterSelection {
                        row: row_index,
                        adapter: entry.index,
                    });
                }
            }
        }
        Ok(Self {
            rows,
            selection_count,
        })
    }

    pub fn rows(&self) -> &[Vec<WeightedAdapter>] {
        &self.rows
    }

    pub fn selection_count(&self) -> usize {
        self.selection_count
    }
}

#[derive(Clone, Copy, Debug)]
struct SelectionRef {
    adapter: usize,
    row: usize,
    coefficient: f32,
}

/// Reusable buffers for grouping selections and holding one row's low-rank projection.
/// The configured byte limit applies to the backing capacities of these buffers.
#[derive(Debug)]
pub struct Scratch {
    entries: Vec<SelectionRef>,
    rank_projection: Vec<f32>,
    max_bytes: usize,
    peak_bytes: usize,
}

impl Scratch {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            entries: Vec::new(),
            rank_projection: Vec::new(),
            max_bytes,
            peak_bytes: 0,
        }
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Current allocated capacity, excluding the caller-owned output tensor.
    pub fn allocated_bytes(&self) -> usize {
        self.entries
            .capacity()
            .saturating_mul(size_of::<SelectionRef>())
            .saturating_add(
                self.rank_projection
                    .capacity()
                    .saturating_mul(size_of::<f32>()),
            )
    }

    /// Largest backing capacity observed during this scratch object's lifetime.
    pub fn peak_bytes(&self) -> usize {
        self.peak_bytes
    }

    fn reserve(&mut self, selection_count: usize, max_rank: usize) -> Result<()> {
        self.entries.clear();
        let entries_capacity = self.entries.capacity().max(selection_count);
        let rank_capacity = self.rank_projection.capacity().max(max_rank);
        let projected_bytes = entries_capacity
            .checked_mul(size_of::<SelectionRef>())
            .and_then(|bytes| {
                rank_capacity
                    .checked_mul(size_of::<f32>())
                    .and_then(|rank_bytes| bytes.checked_add(rank_bytes))
            })
            .ok_or(Error::ScratchLimitExceeded {
                needed: usize::MAX,
                limit: self.max_bytes,
            })?;
        if projected_bytes > self.max_bytes {
            return Err(Error::ScratchLimitExceeded {
                needed: projected_bytes,
                limit: self.max_bytes,
            });
        }
        if selection_count > self.entries.capacity() {
            self.entries
                .try_reserve_exact(selection_count)
                .map_err(|_| Error::AllocationFailed)?;
        }
        if max_rank > self.rank_projection.capacity() {
            self.rank_projection
                .try_reserve_exact(max_rank.saturating_sub(self.rank_projection.len()))
                .map_err(|_| Error::AllocationFailed)?;
        }
        let actual = self.allocated_bytes();
        if actual > self.max_bytes {
            return Err(Error::ScratchLimitExceeded {
                needed: actual,
                limit: self.max_bytes,
            });
        }
        self.peak_bytes = self.peak_bytes.max(actual);
        self.rank_projection.resize(max_rank, 0.0);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ExecutionStats {
    pub grouping_time: Duration,
    pub peak_scratch_bytes: usize,
}

#[derive(Debug)]
pub struct DenseOracleResult {
    /// Caller-visible result, not included in `scratch_bytes`.
    pub output: Vec<f32>,
    /// Peak temporary dense delta allocation (`input_dim * output_dim * sizeof(f32)`).
    pub scratch_bytes: usize,
}

/// Conservative low-rank memory bound: selection records plus all rows' rank tile and
/// small vector metadata allowance. The direct engine stores one rank vector per call.
pub fn low_rank_scratch_bound(batch: usize, max_rank: usize, selection_count: usize) -> usize {
    selection_count
        .saturating_mul(size_of::<SelectionRef>())
        .saturating_add(
            batch
                .saturating_mul(max_rank)
                .saturating_mul(size_of::<f32>()),
        )
        .saturating_add(64)
}

fn validate_call(
    input: MatrixView2<'_>,
    base: MatrixView2<'_>,
    bank: &AdapterBank<'_>,
    selections: &SelectionBatch,
) -> Result<()> {
    if input.cols != base.rows || input.cols != bank.input_dim || base.cols != bank.output_dim {
        return Err(Error::InvalidDimensions(
            "input, base weights, and adapter bank dimensions do not agree",
        ));
    }
    if input.rows != selections.rows.len() {
        return Err(Error::InvalidDimensions(
            "selection row count must equal input batch size",
        ));
    }
    for (row_index, row) in selections.rows.iter().enumerate() {
        for entry in row {
            if entry.index >= bank.adapters.len() {
                return Err(Error::AdapterIndexOutOfRange {
                    row: row_index,
                    adapter: entry.index,
                });
            }
            let coefficient = entry.weight * bank.adapters[entry.index].scale;
            if !coefficient.is_finite() {
                return Err(Error::NonFiniteValue("weighted adapter scale"));
            }
        }
    }
    Ok(())
}

/// Project the base weights and then add direct grouped `x A B` contributions in FP32.
/// Group order is ascending adapter index; rows within each group are ascending.
pub fn execute_into(
    input: MatrixView2<'_>,
    base: MatrixView2<'_>,
    bank: &AdapterBank<'_>,
    selections: &SelectionBatch,
    scratch: &mut Scratch,
    output: &mut [f32],
) -> Result<ExecutionStats> {
    validate_call(input, base, bank, selections)?;
    let output_len = input
        .rows
        .checked_mul(base.cols)
        .ok_or(Error::InvalidDimensions("output element count overflow"))?;
    if output.len() != output_len {
        return Err(Error::OutputLengthMismatch {
            expected: output_len,
            actual: output.len(),
        });
    }
    scratch.reserve(selections.selection_count, bank.max_rank)?;

    // Base projection is deliberately kept separate from the adapter path.
    for row in 0..input.rows {
        for out_col in 0..base.cols {
            let mut sum = 0.0f32;
            for in_col in 0..input.cols {
                sum += input.get(row, in_col) * base.get(in_col, out_col);
                if !sum.is_finite() {
                    return Err(Error::NonFiniteComputation);
                }
            }
            output[row * base.cols + out_col] = sum;
        }
    }

    let grouping_started = Instant::now();
    for (row_index, row) in selections.rows.iter().enumerate() {
        for selected in row {
            let adapter = bank.adapters[selected.index];
            scratch.entries.push(SelectionRef {
                adapter: selected.index,
                row: row_index,
                coefficient: selected.weight * adapter.scale,
            });
        }
    }
    scratch
        .entries
        .sort_unstable_by_key(|selection| (selection.adapter, selection.row));
    let grouping_time = grouping_started.elapsed();

    for selection in &scratch.entries {
        let adapter = bank.adapters[selection.adapter];
        scratch.rank_projection.fill(0.0);
        for in_col in 0..input.cols {
            let x = input.get(selection.row, in_col);
            for rank_col in 0..adapter.a.cols {
                let index = rank_col;
                scratch.rank_projection[index] += x * adapter.a.get(in_col, rank_col);
                if !scratch.rank_projection[index].is_finite() {
                    return Err(Error::NonFiniteComputation);
                }
            }
        }
        for out_col in 0..base.cols {
            let mut projected = 0.0f32;
            for (rank_col, rank_value) in
                scratch.rank_projection[..adapter.a.cols].iter().enumerate()
            {
                projected += *rank_value * adapter.b.get(rank_col, out_col);
                if !projected.is_finite() {
                    return Err(Error::NonFiniteComputation);
                }
            }
            let contribution = selection.coefficient * projected;
            let output_index = selection.row * base.cols + out_col;
            let updated = output[output_index] + contribution;
            if !contribution.is_finite() || !updated.is_finite() {
                return Err(Error::NonFiniteComputation);
            }
            output[output_index] = updated;
        }
    }

    Ok(ExecutionStats {
        grouping_time,
        peak_scratch_bytes: scratch.peak_bytes,
    })
}

/// Small-shape correctness oracle that explicitly materializes one dense delta per row.
/// `max_scratch_bytes` limits only the temporary dense delta, which is reported explicitly.
pub fn dense_oracle(
    input: MatrixView2<'_>,
    base: MatrixView2<'_>,
    bank: &AdapterBank<'_>,
    selections: &SelectionBatch,
    max_scratch_bytes: usize,
) -> Result<DenseOracleResult> {
    validate_call(input, base, bank, selections)?;
    let delta_len = input
        .cols
        .checked_mul(base.cols)
        .ok_or(Error::InvalidDimensions(
            "dense delta element count overflow",
        ))?;
    let scratch_bytes =
        delta_len
            .checked_mul(size_of::<f32>())
            .ok_or(Error::DenseOracleLimitExceeded {
                needed: usize::MAX,
                limit: max_scratch_bytes,
            })?;
    if scratch_bytes > max_scratch_bytes {
        return Err(Error::DenseOracleLimitExceeded {
            needed: scratch_bytes,
            limit: max_scratch_bytes,
        });
    }
    let output_len = input
        .rows
        .checked_mul(base.cols)
        .ok_or(Error::InvalidDimensions("output element count overflow"))?;
    let mut output = Vec::new();
    output
        .try_reserve_exact(output_len)
        .map_err(|_| Error::AllocationFailed)?;
    output.resize(output_len, 0.0f32);
    let mut delta = Vec::new();
    delta
        .try_reserve_exact(delta_len)
        .map_err(|_| Error::AllocationFailed)?;
    delta.resize(delta_len, 0.0f32);

    for row in 0..input.rows {
        delta.fill(0.0);
        for selected in &selections.rows[row] {
            let adapter = bank.adapters[selected.index];
            let coefficient = selected.weight * adapter.scale;
            for in_col in 0..input.cols {
                for out_col in 0..base.cols {
                    let mut product = 0.0f32;
                    for rank_col in 0..adapter.a.cols {
                        product +=
                            adapter.a.get(in_col, rank_col) * adapter.b.get(rank_col, out_col);
                        if !product.is_finite() {
                            return Err(Error::NonFiniteComputation);
                        }
                    }
                    let index = in_col * base.cols + out_col;
                    delta[index] += coefficient * product;
                    if !delta[index].is_finite() {
                        return Err(Error::NonFiniteComputation);
                    }
                }
            }
        }
        for out_col in 0..base.cols {
            let mut base_sum = 0.0f32;
            let mut delta_sum = 0.0f32;
            for in_col in 0..input.cols {
                base_sum += input.get(row, in_col) * base.get(in_col, out_col);
                delta_sum += input.get(row, in_col) * delta[in_col * base.cols + out_col];
                if !base_sum.is_finite() || !delta_sum.is_finite() {
                    return Err(Error::NonFiniteComputation);
                }
            }
            let value = base_sum + delta_sum;
            if !value.is_finite() {
                return Err(Error::NonFiniteComputation);
            }
            output[row * base.cols + out_col] = value;
        }
    }

    Ok(DenseOracleResult {
        output,
        scratch_bytes,
    })
}
