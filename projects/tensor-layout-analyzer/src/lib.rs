//! Checked tensor layout arithmetic and copy/view predictions.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DType {
    Bool,
    I8,
    U8,
    F16,
    BF16,
    I32,
    F32,
    I64,
    F64,
}

impl DType {
    pub const fn size_bytes(self) -> u64 {
        match self {
            Self::Bool | Self::I8 | Self::U8 => 1,
            Self::F16 | Self::BF16 => 2,
            Self::I32 | Self::F32 => 4,
            Self::I64 | Self::F64 => 8,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryFormat {
    RowMajor,
    ColumnMajor,
    Explicit,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LayoutError {
    RankMismatch { shape: usize, strides: usize },
    NegativeDimension { axis: usize },
    Overflow(&'static str),
    InvalidPermutation,
    InvalidSlice { axis: usize },
    ElementCountMismatch { source: u64, target: u64 },
    UnsupportedInferredDimension,
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for LayoutError {}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct TensorLayout {
    pub shape: Vec<u64>,
    pub strides: Vec<u64>,
    #[serde(default)]
    pub storage_offset_elements: u64,
    pub dtype: DType,
    pub format: MemoryFormat,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Prediction {
    pub requires_copy: bool,
    pub reason: &'static str,
    pub layout: TensorLayout,
}

impl TensorLayout {
    pub fn row_major(shape: Vec<u64>, dtype: DType) -> Result<Self, LayoutError> {
        let strides = contiguous_strides(&shape, false)?;
        Self::new(shape, strides, dtype, MemoryFormat::RowMajor)
    }
    pub fn column_major(shape: Vec<u64>, dtype: DType) -> Result<Self, LayoutError> {
        let strides = contiguous_strides(&shape, true)?;
        Self::new(shape, strides, dtype, MemoryFormat::ColumnMajor)
    }
    pub fn explicit(shape: Vec<u64>, strides: Vec<u64>, dtype: DType) -> Result<Self, LayoutError> {
        Self::new(shape, strides, dtype, MemoryFormat::Explicit)
    }
    pub fn new(
        shape: Vec<u64>,
        strides: Vec<u64>,
        dtype: DType,
        format: MemoryFormat,
    ) -> Result<Self, LayoutError> {
        if shape.len() != strides.len() {
            return Err(LayoutError::RankMismatch {
                shape: shape.len(),
                strides: strides.len(),
            });
        }
        checked_numel(&shape)?;
        let out = Self {
            shape,
            strides,
            storage_offset_elements: 0,
            dtype,
            format,
        };
        out.byte_size()?;
        Ok(out)
    }
    pub fn rank(&self) -> usize {
        self.shape.len()
    }
    pub fn numel(&self) -> Result<u64, LayoutError> {
        checked_numel(&self.shape)
    }
    /// Logical payload bytes, excluding holes in a strided allocation.
    pub fn byte_size(&self) -> Result<u64, LayoutError> {
        self.numel()?
            .checked_mul(self.dtype.size_bytes())
            .ok_or(LayoutError::Overflow("byte size"))
    }
    /// Minimum storage extent in bytes required to address this tensor.
    pub fn storage_bytes(&self) -> Result<u64, LayoutError> {
        if self.numel()? == 0 {
            return Ok(0);
        }
        let mut max = 0u64;
        for (&dim, &stride) in self.shape.iter().zip(&self.strides) {
            max = max
                .checked_add(
                    (dim - 1)
                        .checked_mul(stride)
                        .ok_or(LayoutError::Overflow("storage extent"))?,
                )
                .ok_or(LayoutError::Overflow("storage extent"))?;
        }
        max.checked_add(self.storage_offset_elements)
            .and_then(|n| n.checked_add(1))
            .and_then(|n| n.checked_mul(self.dtype.size_bytes()))
            .ok_or(LayoutError::Overflow("storage bytes"))
    }
    pub fn is_contiguous(&self, format: MemoryFormat) -> bool {
        if format == MemoryFormat::Explicit {
            return false;
        }
        let expected = match contiguous_strides(&self.shape, format == MemoryFormat::ColumnMajor) {
            Ok(s) => s,
            Err(_) => return false,
        };
        self.strides == expected
    }
    pub fn reshape(&self, target: Vec<u64>) -> Result<Prediction, LayoutError> {
        let src = self.numel()?;
        let dst = checked_numel(&target)?;
        if src != dst {
            return Err(LayoutError::ElementCountMismatch {
                source: src,
                target: dst,
            });
        }
        if let Some(strides) = reshape_strides(&self.shape, &self.strides, &target)? {
            Ok(Prediction {
                requires_copy: false,
                reason: "compatible_strides",
                layout: Self::new(target, strides, self.dtype, self.format)?,
            })
        } else {
            Ok(Prediction {
                requires_copy: true,
                reason: "incompatible_stride_groups",
                layout: Self::row_major(target, self.dtype)?,
            })
        }
    }
    pub fn permute(&self, axes: &[usize]) -> Result<Prediction, LayoutError> {
        if axes.len() != self.rank() {
            return Err(LayoutError::InvalidPermutation);
        }
        let mut seen = vec![false; axes.len()];
        for &a in axes {
            if a >= axes.len() || seen[a] {
                return Err(LayoutError::InvalidPermutation);
            }
            seen[a] = true;
        }
        let shape = axes.iter().map(|&a| self.shape[a]).collect();
        let strides = axes.iter().map(|&a| self.strides[a]).collect();
        Ok(Prediction {
            requires_copy: false,
            reason: "permutation_is_view",
            layout: Self::new(shape, strides, self.dtype, MemoryFormat::Explicit)?,
        })
    }
    /// Slice one axis as `start + i * step` for `length` elements.
    pub fn slice(
        &self,
        axis: usize,
        start: u64,
        length: u64,
        step: u64,
    ) -> Result<Prediction, LayoutError> {
        if axis >= self.rank()
            || step == 0
            || start > self.shape[axis]
            || (length > 0
                && start
                    .checked_add(
                        (length - 1)
                            .checked_mul(step)
                            .ok_or(LayoutError::Overflow("slice"))?,
                    )
                    .ok_or(LayoutError::Overflow("slice"))?
                    >= self.shape[axis])
        {
            return Err(LayoutError::InvalidSlice { axis });
        }
        let mut shape = self.shape.clone();
        let mut strides = self.strides.clone();
        shape[axis] = length;
        strides[axis] = strides[axis]
            .checked_mul(step)
            .ok_or(LayoutError::Overflow("slice stride"))?;
        let offset = start
            .checked_mul(self.strides[axis])
            .and_then(|n| n.checked_add(self.storage_offset_elements))
            .ok_or(LayoutError::Overflow("slice offset"))?;
        let mut layout = Self::new(shape, strides, self.dtype, MemoryFormat::Explicit)?;
        layout.storage_offset_elements = offset;
        layout.storage_bytes()?;
        Ok(Prediction {
            requires_copy: false,
            reason: if step == 1 {
                "slice_is_view"
            } else {
                "strided_slice_is_view"
            },
            layout,
        })
    }
    /// Split the leading dimension into equal batches without copying.
    pub fn split_batch(&self, batches: u64) -> Result<Prediction, LayoutError> {
        if self.rank() == 0 || batches == 0 || !self.shape[0].is_multiple_of(batches) {
            return Err(LayoutError::InvalidSlice { axis: 0 });
        }
        let mut shape = self.shape.clone();
        shape[0] /= batches;
        Ok(Prediction {
            requires_copy: false,
            reason: "leading_dimension_batch_view",
            layout: Self::new(
                shape,
                self.strides.clone(),
                self.dtype,
                MemoryFormat::Explicit,
            )?,
        })
    }
    /// Add a broadcast batch dimension. The new axis has zero stride.
    pub fn broadcast_batch(&self, batches: u64) -> Result<Prediction, LayoutError> {
        let mut shape = Vec::with_capacity(self.rank() + 1);
        shape.push(batches);
        shape.extend_from_slice(&self.shape);
        let mut strides = Vec::with_capacity(self.rank() + 1);
        strides.push(0);
        strides.extend_from_slice(&self.strides);
        Ok(Prediction {
            requires_copy: false,
            reason: "broadcast_batch_view",
            layout: Self::new(shape, strides, self.dtype, MemoryFormat::Explicit)?,
        })
    }
}

pub fn checked_numel(shape: &[u64]) -> Result<u64, LayoutError> {
    shape.iter().try_fold(1u64, |n, &d| {
        n.checked_mul(d)
            .ok_or(LayoutError::Overflow("element count"))
    })
}
pub fn checked_shape(shape: &[i64]) -> Result<Vec<u64>, LayoutError> {
    shape
        .iter()
        .enumerate()
        .map(|(axis, &d)| u64::try_from(d).map_err(|_| LayoutError::NegativeDimension { axis }))
        .collect()
}
fn contiguous_strides(shape: &[u64], column: bool) -> Result<Vec<u64>, LayoutError> {
    let mut out = vec![1; shape.len()];
    let mut running = 1u64;
    if column {
        for i in 0..shape.len() {
            out[i] = running;
            running = running
                .checked_mul(shape[i])
                .ok_or(LayoutError::Overflow("stride"))?;
        }
    } else {
        for i in (0..shape.len()).rev() {
            out[i] = running;
            running = running
                .checked_mul(shape[i])
                .ok_or(LayoutError::Overflow("stride"))?;
        }
    }
    Ok(out)
}

/// Computes strides for a reshape using adjacent contiguous stride groups.
fn reshape_strides(
    old_shape: &[u64],
    old_strides: &[u64],
    new_shape: &[u64],
) -> Result<Option<Vec<u64>>, LayoutError> {
    if old_shape.contains(&0) || new_shape.contains(&0) {
        return Ok(Some(contiguous_strides(new_shape, false)?));
    }
    let old: Vec<(u64, u64)> = old_shape
        .iter()
        .copied()
        .zip(old_strides.iter().copied())
        .filter(|(d, _)| *d != 1)
        .collect();
    let new: Vec<u64> = new_shape.iter().copied().filter(|&d| d != 1).collect();
    if old.is_empty() {
        return Ok(Some(contiguous_strides(new_shape, false)?));
    }
    let mut output = vec![0; new_shape.len()];
    let mut oi = 0usize;
    let mut ni = 0usize;
    while oi < old.len() && ni < new.len() {
        let mut old_end = oi + 1;
        let mut new_end = ni + 1;
        let mut old_prod = old[oi].0;
        let mut new_prod = new[ni];
        while old_prod != new_prod {
            if old_prod < new_prod {
                if old_end >= old.len()
                    || old[old_end - 1].1 != old[old_end].1.saturating_mul(old[old_end].0)
                {
                    return Ok(None);
                }
                old_prod = old_prod
                    .checked_mul(old[old_end].0)
                    .ok_or(LayoutError::Overflow("reshape"))?;
                old_end += 1;
            } else {
                if new_end >= new.len() {
                    return Ok(None);
                }
                new_prod = new_prod
                    .checked_mul(new[new_end])
                    .ok_or(LayoutError::Overflow("reshape"))?;
                new_end += 1;
            }
        }
        for j in ni..new_end {
            let mut stride = old[old_end - 1].1;
            for k in (j + 1..new_end).rev() {
                stride = stride
                    .checked_mul(new[k])
                    .ok_or(LayoutError::Overflow("reshape stride"))?;
            }
            // Fill corresponding non-singleton axes below after retaining their indices.
            let _ = stride;
        }
        // Rebuild all output strides by matching each new axis to its source group.
        let old_group_stride = old[old_end - 1].1;
        let group_axes: Vec<usize> = (ni..new_end).collect();
        let mut stride = old_group_stride;
        for &j in group_axes.iter().rev() {
            let actual = (0..new_shape.len())
                .filter(|&k| new_shape[k] != 1)
                .nth(j)
                .unwrap();
            output[actual] = stride;
            stride = stride
                .checked_mul(new[j])
                .ok_or(LayoutError::Overflow("reshape stride"))?;
        }
        oi = old_end;
        ni = new_end;
    }
    if oi != old.len() || ni != new.len() {
        return Ok(None);
    }
    // Singleton axes do not constrain layout; assign standard neighboring strides.
    for i in (0..new_shape.len()).rev() {
        if new_shape[i] == 1 {
            output[i] = if i + 1 < new_shape.len() {
                output[i + 1].checked_mul(new_shape[i + 1]).unwrap_or(1)
            } else {
                1
            };
        }
    }
    Ok(Some(output))
}
