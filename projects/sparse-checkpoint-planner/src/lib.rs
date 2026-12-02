//! Validated sparse tensor encodings and a deterministic checkpoint layout estimator.

use serde::Serialize;
use std::collections::BTreeSet;
use std::fmt;

/// Safety bound that keeps row-pointer allocations and serialized indices practical.
pub const MAX_DIMENSION: u32 = 1 << 30;
const VALUE_BYTES: u64 = 4;
const INDEX_BYTES: u64 = 4;
const BLOCK_HEADER_BYTES: u64 = 16;
const SHARD_HEADER_BYTES: u64 = 24;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Entry {
    pub row: u32,
    pub col: u32,
    pub value: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SparseTensor {
    rows: u32,
    cols: u32,
    entries: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CsrTensor {
    rows: u32,
    cols: u32,
    row_ptr: Vec<u32>,
    col_idx: Vec<u32>,
    values: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TensorError {
    InvalidDimensions,
    LengthMismatch,
    RowPointerShape,
    RowPointerBounds,
    ColumnOutOfBounds { row: u32, col: u32 },
    CoordinateOutOfBounds { row: u32, col: u32 },
    DuplicateCoordinate { row: u32, col: u32 },
    UnsortedCsrRow { row: u32 },
    NonFiniteValue,
}

impl fmt::Display for TensorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for TensorError {}

fn check_dims(rows: u32, cols: u32) -> Result<(), TensorError> {
    if rows == 0 || cols == 0 || rows > MAX_DIMENSION || cols > MAX_DIMENSION {
        return Err(TensorError::InvalidDimensions);
    }
    Ok(())
}

impl SparseTensor {
    /// Builds a canonical COO tensor. Input order is normalized, duplicates are rejected.
    pub fn from_coo(rows: u32, cols: u32, mut entries: Vec<Entry>) -> Result<Self, TensorError> {
        check_dims(rows, cols)?;
        for e in &entries {
            if e.row >= rows || e.col >= cols {
                return Err(TensorError::CoordinateOutOfBounds {
                    row: e.row,
                    col: e.col,
                });
            }
            if !e.value.is_finite() {
                return Err(TensorError::NonFiniteValue);
            }
        }
        entries.sort_by_key(|e| (e.row, e.col));
        for pair in entries.windows(2) {
            if (pair[0].row, pair[0].col) == (pair[1].row, pair[1].col) {
                return Err(TensorError::DuplicateCoordinate {
                    row: pair[0].row,
                    col: pair[0].col,
                });
            }
        }
        Ok(Self {
            rows,
            cols,
            entries,
        })
    }

    pub fn rows(&self) -> u32 {
        self.rows
    }
    pub fn cols(&self) -> u32 {
        self.cols
    }
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
    pub fn nnz(&self) -> usize {
        self.entries.len()
    }

    pub fn to_csr(&self) -> CsrTensor {
        let mut row_ptr = vec![0u32; self.rows as usize + 1];
        for e in &self.entries {
            row_ptr[e.row as usize + 1] += 1;
        }
        for i in 1..row_ptr.len() {
            row_ptr[i] += row_ptr[i - 1];
        }
        CsrTensor {
            rows: self.rows,
            cols: self.cols,
            row_ptr,
            col_idx: self.entries.iter().map(|e| e.col).collect(),
            values: self.entries.iter().map(|e| e.value).collect(),
        }
    }
}

impl CsrTensor {
    pub fn new(
        rows: u32,
        cols: u32,
        row_ptr: Vec<u32>,
        col_idx: Vec<u32>,
        values: Vec<f32>,
    ) -> Result<Self, TensorError> {
        check_dims(rows, cols)?;
        if row_ptr.len() != rows as usize + 1 {
            return Err(TensorError::RowPointerShape);
        }
        if col_idx.len() != values.len() {
            return Err(TensorError::LengthMismatch);
        }
        if row_ptr.first() != Some(&0) || row_ptr.last().copied() != Some(col_idx.len() as u32) {
            return Err(TensorError::RowPointerBounds);
        }
        for pair in row_ptr.windows(2) {
            if pair[0] > pair[1] || pair[1] as usize > col_idx.len() {
                return Err(TensorError::RowPointerBounds);
            }
        }
        if values.iter().any(|v| !v.is_finite()) {
            return Err(TensorError::NonFiniteValue);
        }
        for row in 0..rows as usize {
            let start = row_ptr[row] as usize;
            let end = row_ptr[row + 1] as usize;
            let cols_in_row = &col_idx[start..end];
            if cols_in_row.iter().any(|&c| c >= cols) {
                let col = *cols_in_row.iter().find(|&&c| c >= cols).unwrap_or(&0);
                return Err(TensorError::ColumnOutOfBounds {
                    row: row as u32,
                    col,
                });
            }
            if cols_in_row.windows(2).any(|w| w[0] >= w[1]) {
                return Err(TensorError::UnsortedCsrRow { row: row as u32 });
            }
        }
        Ok(Self {
            rows,
            cols,
            row_ptr,
            col_idx,
            values,
        })
    }

    pub fn rows(&self) -> u32 {
        self.rows
    }
    pub fn cols(&self) -> u32 {
        self.cols
    }
    pub fn nnz(&self) -> usize {
        self.values.len()
    }
    pub fn row_ptr(&self) -> &[u32] {
        &self.row_ptr
    }
    pub fn col_idx(&self) -> &[u32] {
        &self.col_idx
    }
    pub fn values(&self) -> &[f32] {
        &self.values
    }

    pub fn to_coo(&self) -> Result<SparseTensor, TensorError> {
        let mut entries = Vec::with_capacity(self.nnz());
        for r in 0..self.rows as usize {
            for i in self.row_ptr[r] as usize..self.row_ptr[r + 1] as usize {
                entries.push(Entry {
                    row: r as u32,
                    col: self.col_idx[i],
                    value: self.values[i],
                });
            }
        }
        SparseTensor::from_coo(self.rows, self.cols, entries)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Encoding {
    Coo,
    Csr,
}

impl Encoding {
    pub fn storage_bytes(self, tensor: &SparseTensor) -> u64 {
        match self {
            Self::Coo => tensor.nnz() as u64 * (VALUE_BYTES + 2 * INDEX_BYTES),
            Self::Csr => {
                tensor.nnz() as u64 * (VALUE_BYTES + INDEX_BYTES)
                    + (tensor.rows as u64 + 1) * INDEX_BYTES
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct AccessPattern {
    /// Inclusive start, exclusive end in each dimension.
    pub row_start: u32,
    pub row_end: u32,
    pub col_start: u32,
    pub col_end: u32,
}

impl AccessPattern {
    pub fn validate(self, tensor: &SparseTensor) -> Result<(), PlanError> {
        if self.row_start > self.row_end
            || self.row_end > tensor.rows
            || self.col_start > self.col_end
            || self.col_end > tensor.cols
        {
            return Err(PlanError::InvalidAccessPattern);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct LayoutConfig {
    pub encoding: Encoding,
    /// Maximum bytes assigned to one data block, excluding its fixed header.
    pub block_bytes: u64,
    /// Maximum encoded bytes assigned to a shard, including its fixed header.
    pub shard_byte_limit: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Block {
    pub first_entry: usize,
    pub entry_count: usize,
    pub shard: usize,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LayoutPlan {
    pub config: LayoutConfig,
    pub blocks: Vec<Block>,
    pub shard_bytes: Vec<u64>,
    pub storage_bytes: u64,
    pub metadata_bytes: u64,
    pub encoded_bytes: u64,
    pub nnz: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    InvalidBlockSize,
    ShardLimitTooSmall,
    InvalidAccessPattern,
    ArithmeticOverflow,
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for PlanError {}

fn entry_bytes(encoding: Encoding) -> u64 {
    match encoding {
        Encoding::Coo => VALUE_BYTES + 2 * INDEX_BYTES,
        Encoding::Csr => VALUE_BYTES + INDEX_BYTES,
    }
}

/// Packs the canonical coordinate sequence into blocks, then greedily assigns whole blocks to shards.
/// CSR row pointers are stored once as global metadata; COO and CSR data-entry bytes remain exact.
pub fn plan_layout(tensor: &SparseTensor, config: LayoutConfig) -> Result<LayoutPlan, PlanError> {
    let per_entry = entry_bytes(config.encoding);
    if config.block_bytes < per_entry {
        return Err(PlanError::InvalidBlockSize);
    }
    let block_capacity = (config.block_bytes / per_entry) as usize;
    let csr_metadata = if config.encoding == Encoding::Csr {
        (tensor.rows as u64 + 1) * INDEX_BYTES
    } else {
        0
    };
    let max_shard_data = config
        .shard_byte_limit
        .checked_sub(SHARD_HEADER_BYTES)
        .ok_or(PlanError::ShardLimitTooSmall)?;
    if max_shard_data < per_entry || config.shard_byte_limit < SHARD_HEADER_BYTES {
        return Err(PlanError::ShardLimitTooSmall);
    }
    let max_blocks_per_shard = (max_shard_data / (per_entry + BLOCK_HEADER_BYTES)).max(1) as usize;
    let mut blocks = Vec::new();
    let mut start = 0;
    let mut shard = 0usize;
    let mut blocks_in_shard = 0usize;
    let mut shard_data_bytes = 0u64;
    let mut shard_bytes = vec![SHARD_HEADER_BYTES];
    for chunk in tensor.entries.chunks(block_capacity) {
        let count = chunk.len();
        let data_bytes = count as u64 * per_entry;
        let block_bytes = data_bytes + BLOCK_HEADER_BYTES;
        if block_bytes > max_shard_data {
            return Err(PlanError::ShardLimitTooSmall);
        }
        if blocks_in_shard > 0
            && (blocks_in_shard >= max_blocks_per_shard
                || shard_data_bytes + block_bytes > max_shard_data)
        {
            shard += 1;
            blocks_in_shard = 0;
            shard_data_bytes = 0;
            shard_bytes.push(SHARD_HEADER_BYTES);
        }
        blocks.push(Block {
            first_entry: start,
            entry_count: count,
            shard,
            bytes: block_bytes,
        });
        shard_bytes[shard] = shard_bytes[shard]
            .checked_add(block_bytes)
            .ok_or(PlanError::ArithmeticOverflow)?;
        shard_data_bytes += block_bytes;
        blocks_in_shard += 1;
        start += count;
    }
    let entry_storage = tensor.nnz() as u64 * per_entry;
    let block_metadata = blocks.len() as u64 * BLOCK_HEADER_BYTES;
    let shard_metadata = shard_bytes.len() as u64 * SHARD_HEADER_BYTES;
    let metadata_bytes = block_metadata + shard_metadata + csr_metadata;
    let storage_bytes = entry_storage + metadata_bytes;
    let encoded_bytes = entry_storage + block_metadata + csr_metadata;
    Ok(LayoutPlan {
        config,
        blocks,
        shard_bytes,
        storage_bytes,
        metadata_bytes,
        encoded_bytes,
        nnz: tensor.nnz(),
    })
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AccessEstimate {
    pub matching_entries: usize,
    pub blocks_read: usize,
    pub shards_touched: usize,
    pub metadata_bytes: u64,
    pub bytes_read: u64,
    pub useful_value_bytes: u64,
    pub read_amplification: f64,
}

pub fn estimate_access(
    tensor: &SparseTensor,
    plan: &LayoutPlan,
    pattern: AccessPattern,
) -> Result<AccessEstimate, PlanError> {
    pattern.validate(tensor)?;
    let matching: BTreeSet<usize> = tensor
        .entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            (e.row >= pattern.row_start
                && e.row < pattern.row_end
                && e.col >= pattern.col_start
                && e.col < pattern.col_end)
                .then_some(i)
        })
        .collect();
    let touched: Vec<&Block> = plan
        .blocks
        .iter()
        .filter(|b| (b.first_entry..b.first_entry + b.entry_count).any(|i| matching.contains(&i)))
        .collect();
    let shards: BTreeSet<usize> = touched.iter().map(|b| b.shard).collect();
    let csr_meta = if plan.config.encoding == Encoding::Csr {
        (tensor.rows as u64 + 1) * INDEX_BYTES
    } else {
        0
    };
    let metadata_bytes = touched.len() as u64 * BLOCK_HEADER_BYTES
        + shards.len() as u64 * SHARD_HEADER_BYTES
        + csr_meta;
    let bytes_read: u64 = touched.iter().map(|b| b.bytes).sum::<u64>()
        + shards.len() as u64 * SHARD_HEADER_BYTES
        + csr_meta;
    let useful_value_bytes = matching.len() as u64 * VALUE_BYTES;
    let read_amplification = if useful_value_bytes == 0 {
        0.0
    } else {
        bytes_read as f64 / useful_value_bytes as f64
    };
    Ok(AccessEstimate {
        matching_entries: matching.len(),
        blocks_read: touched.len(),
        shards_touched: shards.len(),
        metadata_bytes,
        bytes_read,
        useful_value_bytes,
        read_amplification,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> SparseTensor {
        SparseTensor::from_coo(
            3,
            5,
            vec![
                Entry {
                    row: 0,
                    col: 1,
                    value: 1.0,
                },
                Entry {
                    row: 0,
                    col: 4,
                    value: 2.0,
                },
                Entry {
                    row: 2,
                    col: 0,
                    value: 3.0,
                },
                Entry {
                    row: 2,
                    col: 3,
                    value: 4.0,
                },
            ],
        )
        .unwrap()
    }

    #[test]
    fn validates_and_round_trips_coo_csr() {
        let t = fixture();
        let csr = t.to_csr();
        assert_eq!(csr.row_ptr(), &[0, 2, 2, 4]);
        assert_eq!(csr.to_coo().unwrap(), t);
        assert!(matches!(
            SparseTensor::from_coo(
                2,
                2,
                vec![Entry {
                    row: 2,
                    col: 0,
                    value: 1.0
                }]
            ),
            Err(TensorError::CoordinateOutOfBounds { .. })
        ));
        assert!(matches!(
            CsrTensor::new(2, 3, vec![0, 1, 1], vec![3], vec![1.0]),
            Err(TensorError::ColumnOutOfBounds { .. })
        ));
    }

    #[test]
    fn exact_storage_and_read_amplification_fixture() {
        let t = fixture();
        assert_eq!(Encoding::Coo.storage_bytes(&t), 48);
        assert_eq!(Encoding::Csr.storage_bytes(&t), 48); // values + column indices + four row pointers
        let p = plan_layout(
            &t,
            LayoutConfig {
                encoding: Encoding::Coo,
                block_bytes: 64,
                shard_byte_limit: 100,
            },
        )
        .unwrap();
        assert_eq!(p.blocks.len(), 1);
        assert_eq!(p.storage_bytes, 88); // 48 entry bytes + 16 block + 24 shard
        let estimate = estimate_access(
            &t,
            &p,
            AccessPattern {
                row_start: 2,
                row_end: 3,
                col_start: 3,
                col_end: 4,
            },
        )
        .unwrap();
        assert_eq!(estimate.matching_entries, 1);
        assert_eq!(estimate.bytes_read, 88);
        assert_eq!(estimate.metadata_bytes, 40);
        assert_eq!(estimate.read_amplification, 22.0);
    }
}
