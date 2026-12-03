//! Versioned, bounded input formats for activation calibration.
//!
//! JSONL files contain one or more records with the same metadata. Each record
//! contributes the next consecutive chunk of the flattened `values` array; the
//! concatenated array must have exactly `product(shape)` elements. This permits
//! producers to stream large tensors without changing the tensor's shape.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{BufRead, Write};

pub const SCHEMA_VERSION: u16 = 1;
pub const MAX_RANK: usize = 16;
/// Upper bound for values accepted from any one input. It protects decoders
/// from untrusted length fields and keeps calibration memory use predictable.
pub const MAX_VALUES: usize = 16 * 1024 * 1024;
/// Aggregate JSONL size bound, including repeated metadata and line endings.
pub const MAX_JSONL_BYTES: usize = 256 * 1024 * 1024;
const BINARY_MAGIC: &[u8; 4] = b"AQCB";
const ACTIVATION_BINARY_HEADER_LEN: usize = 27;
const HISTOGRAM_BINARY_HEADER_LEN: usize = 43;

/// Whether the intended quantized representation uses a signed or unsigned
/// integer range.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Signedness {
    Signed,
    Unsigned,
}

/// A flattened activation tensor and the metadata needed to interpret it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActivationData {
    pub version: u16,
    pub shape: Vec<usize>,
    /// Optional channel/group axis in `shape` coordinates.
    pub axis: Option<usize>,
    pub signedness: Signedness,
    /// Maximum number of scalar values admitted for this calibration input.
    pub sample_budget: usize,
    pub values: Vec<f32>,
}

/// A bounded histogram for one tensor distribution or a channel-by-bin table.
/// When `axis` is present, `counts` is laid out as `channels * bins`, where
/// channels is `shape[axis]`; otherwise it contains one `bins`-wide row.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HistogramData {
    pub version: u16,
    pub shape: Vec<usize>,
    pub axis: Option<usize>,
    pub signedness: Signedness,
    pub sample_budget: usize,
    pub min: f32,
    pub max: f32,
    pub bins: usize,
    pub counts: Vec<u64>,
}

impl ActivationData {
    pub fn validate(&self) -> Result<(), InputError> {
        validate_metadata(self.version, &self.shape, self.axis, self.sample_budget)?;
        let expected = checked_element_count(&self.shape)?;
        if self.values.len() != expected {
            return Err(InputError::ShapeValueCount {
                expected,
                actual: self.values.len(),
            });
        }
        validate_values(&self.values, self.sample_budget)
    }
}

impl HistogramData {
    pub fn validate(&self) -> Result<(), InputError> {
        validate_common_metadata(self.version, &self.shape, self.axis, self.sample_budget)?;
        checked_element_count(&self.shape)?;
        validate_histogram(self)
    }
}

/// Errors from schema parsing, validation, and binary encoding.
#[derive(Debug, PartialEq)]
pub enum InputError {
    Io(String),
    Json(String),
    TruncatedBinary,
    BadMagic,
    UnsupportedVersion(u16),
    InvalidSignedness(u8),
    InvalidKind(u8),
    InvalidRank(usize),
    InvalidDimension { axis: usize },
    InvalidAxis { axis: usize, rank: usize },
    InvalidSampleBudget(usize),
    InvalidBinCount(usize),
    InvalidChunkSize,
    EmptyChunk { line: usize },
    SampleBudgetExceeded { budget: usize, actual: usize },
    ShapeTooLarge,
    ShapeValueCount { expected: usize, actual: usize },
    NonFiniteValue { index: usize },
    MixedMetadata { line: usize, field: &'static str },
    EmptyJsonl,
    TrailingBinaryData,
    LengthOverflow,
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "input I/O error: {message}"),
            Self::Json(message) => write!(f, "invalid JSONL record: {message}"),
            Self::TruncatedBinary => write!(f, "truncated AQCB binary input"),
            Self::BadMagic => write!(f, "invalid AQCB binary magic"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported activation schema version {version}")
            }
            Self::InvalidSignedness(value) => {
                write!(f, "invalid binary signedness tag {value}")
            }
            Self::InvalidKind(value) => write!(f, "invalid AQCB binary kind tag {value}"),
            Self::InvalidRank(rank) => {
                write!(f, "rank {rank} is outside 1..={MAX_RANK}")
            }
            Self::InvalidDimension { axis } => {
                write!(f, "dimension at axis {axis} must be nonzero")
            }
            Self::InvalidAxis { axis, rank } => {
                write!(f, "axis {axis} is outside tensor rank {rank}")
            }
            Self::InvalidSampleBudget(budget) => {
                write!(f, "sample budget {budget} is outside 1..={MAX_VALUES}")
            }
            Self::InvalidBinCount(bins) => {
                write!(f, "histogram bin count {bins} is outside 1..={MAX_VALUES}")
            }
            Self::InvalidChunkSize => write!(f, "JSONL chunk size must be nonzero"),
            Self::EmptyChunk { line } => write!(f, "JSONL line {line} contains an empty chunk"),
            Self::SampleBudgetExceeded { budget, actual } => write!(
                f,
                "activation has {actual} values, exceeding sample budget {budget}"
            ),
            Self::ShapeTooLarge => write!(f, "shape element count exceeds the supported bound"),
            Self::ShapeValueCount { expected, actual } => write!(
                f,
                "shape requires {expected} values but input contains {actual}"
            ),
            Self::NonFiniteValue { index } => {
                write!(
                    f,
                    "activation value at flattened index {index} is not finite"
                )
            }
            Self::MixedMetadata { line, field } => {
                write!(f, "JSONL line {line} has mixed {field} metadata")
            }
            Self::EmptyJsonl => write!(f, "JSONL input contains no records"),
            Self::TrailingBinaryData => write!(f, "unexpected trailing data after AQCB payload"),
            Self::LengthOverflow => write!(f, "input length cannot be represented safely"),
        }
    }
}

impl std::error::Error for InputError {}

/// Parse JSONL records and join their consecutive value chunks.
pub fn parse_jsonl<R: BufRead>(reader: R) -> Result<ActivationData, InputError> {
    let mut reader = reader;
    let mut line_bytes = Vec::new();
    let mut total_bytes = 0usize;
    let mut line_index = 0usize;
    let mut joined: Option<ActivationData> = None;

    while read_bounded_line(&mut reader, &mut line_bytes, &mut total_bytes)? {
        line_index += 1;
        let line_number = line_index;
        let line = String::from_utf8(std::mem::take(&mut line_bytes))
            .map_err(|error| InputError::Json(format!("line {line_number}: {error}")))?;
        if line.trim().is_empty() {
            continue;
        }
        let record: ActivationData = serde_json::from_str(&line)
            .map_err(|error| InputError::Json(format!("line {line_number}: {error}")))?;
        validate_metadata(
            record.version,
            &record.shape,
            record.axis,
            record.sample_budget,
        )?;
        validate_values(&record.values, record.sample_budget)?;
        if record.values.is_empty() {
            return Err(InputError::EmptyChunk { line: line_number });
        }

        match joined.as_mut() {
            None => {
                joined = Some(record);
            }
            Some(accumulated) => {
                if accumulated.version != record.version {
                    return Err(InputError::MixedMetadata {
                        line: line_number,
                        field: "version",
                    });
                }
                if accumulated.shape != record.shape {
                    return Err(InputError::MixedMetadata {
                        line: line_number,
                        field: "shape",
                    });
                }
                if accumulated.axis != record.axis {
                    return Err(InputError::MixedMetadata {
                        line: line_number,
                        field: "axis",
                    });
                }
                if accumulated.signedness != record.signedness {
                    return Err(InputError::MixedMetadata {
                        line: line_number,
                        field: "signedness",
                    });
                }
                if accumulated.sample_budget != record.sample_budget {
                    return Err(InputError::MixedMetadata {
                        line: line_number,
                        field: "sample_budget",
                    });
                }
                let next_len = accumulated
                    .values
                    .len()
                    .checked_add(record.values.len())
                    .ok_or(InputError::LengthOverflow)?;
                if next_len > accumulated.sample_budget {
                    return Err(InputError::SampleBudgetExceeded {
                        budget: accumulated.sample_budget,
                        actual: next_len,
                    });
                }
                accumulated.values.extend(record.values);
            }
        }
    }

    let data = joined.ok_or(InputError::EmptyJsonl)?;
    data.validate()?;
    Ok(data)
}

/// Parse histogram JSONL records and add each record's bin counts to the
/// preceding records. Every record must repeat the same metadata and use the
/// discriminator `kind: "histogram"`.
pub fn parse_histogram_jsonl<R: BufRead>(reader: R) -> Result<HistogramData, InputError> {
    let mut reader = reader;
    let mut line_bytes = Vec::new();
    let mut total_bytes = 0usize;
    let mut line_index = 0usize;
    let mut joined: Option<HistogramData> = None;
    while read_bounded_line(&mut reader, &mut line_bytes, &mut total_bytes)? {
        line_index += 1;
        let line_number = line_index;
        let line = String::from_utf8(std::mem::take(&mut line_bytes))
            .map_err(|error| InputError::Json(format!("line {line_number}: {error}")))?;
        if line.trim().is_empty() {
            continue;
        }
        let mut value: serde_json::Value = serde_json::from_str(&line)
            .map_err(|error| InputError::Json(format!("line {line_number}: {error}")))?;
        let kind = value
            .as_object_mut()
            .and_then(|record| record.remove("kind"))
            .and_then(|kind| kind.as_str().map(str::to_owned));
        if kind.as_deref() != Some("histogram") {
            return Err(InputError::Json(format!(
                "line {line_number}: expected kind=\"histogram\""
            )));
        }
        let record: HistogramData = serde_json::from_value(value)
            .map_err(|error| InputError::Json(format!("line {line_number}: {error}")))?;
        record.validate()?;

        match joined.as_mut() {
            None => joined = Some(record),
            Some(accumulated) => {
                check_histogram_metadata(accumulated, &record, line_number)?;
                for (left, right) in accumulated.counts.iter_mut().zip(record.counts.iter()) {
                    *left = left
                        .checked_add(*right)
                        .ok_or(InputError::SampleBudgetExceeded {
                            budget: accumulated.sample_budget,
                            actual: usize::MAX,
                        })?;
                }
                accumulated.validate()?;
            }
        }
    }
    joined.ok_or(InputError::EmptyJsonl)
}

/// Write a single-record JSONL representation.
pub fn write_jsonl<W: Write>(mut writer: W, data: &ActivationData) -> Result<(), InputError> {
    data.validate()?;
    serde_json::to_writer(&mut writer, data)
        .map_err(|error| InputError::Json(error.to_string()))?;
    writer
        .write_all(b"\n")
        .map_err(|error| InputError::Io(error.to_string()))
}

/// Write JSONL records in bounded chunks. Metadata is repeated on each line.
pub fn write_jsonl_chunked<W: Write>(
    mut writer: W,
    data: &ActivationData,
    chunk_values: usize,
) -> Result<(), InputError> {
    data.validate()?;
    if chunk_values == 0 {
        return Err(InputError::InvalidChunkSize);
    }
    for values in data.values.chunks(chunk_values) {
        let record = ActivationData {
            version: data.version,
            shape: data.shape.clone(),
            axis: data.axis,
            signedness: data.signedness,
            sample_budget: data.sample_budget,
            values: values.to_vec(),
        };
        serde_json::to_writer(&mut writer, &record)
            .map_err(|error| InputError::Json(error.to_string()))?;
        writer
            .write_all(b"\n")
            .map_err(|error| InputError::Io(error.to_string()))?;
    }
    Ok(())
}

/// Write a histogram as one JSONL object, including the histogram kind tag.
pub fn write_histogram_jsonl<W: Write>(
    mut writer: W,
    data: &HistogramData,
) -> Result<(), InputError> {
    data.validate()?;
    let mut record =
        serde_json::to_value(data).map_err(|error| InputError::Json(error.to_string()))?;
    record
        .as_object_mut()
        .ok_or_else(|| InputError::Json("histogram did not serialize as an object".to_owned()))?
        .insert(
            "kind".to_owned(),
            serde_json::Value::String("histogram".to_owned()),
        );
    serde_json::to_writer(&mut writer, &record)
        .map_err(|error| InputError::Json(error.to_string()))?;
    writer
        .write_all(b"\n")
        .map_err(|error| InputError::Io(error.to_string()))
}

/// Encode one activation tensor in the compact AQCB version-1 format.
pub fn encode_binary(data: &ActivationData) -> Result<Vec<u8>, InputError> {
    data.validate()?;
    let rank =
        u8::try_from(data.shape.len()).map_err(|_| InputError::InvalidRank(data.shape.len()))?;
    let count = u64::try_from(data.values.len()).map_err(|_| InputError::LengthOverflow)?;
    let budget = u64::try_from(data.sample_budget).map_err(|_| InputError::LengthOverflow)?;
    let mut output = Vec::with_capacity(
        ACTIVATION_BINARY_HEADER_LEN
            .checked_add(data.shape.len() * 8)
            .and_then(|size| size.checked_add(data.values.len() * 4))
            .ok_or(InputError::LengthOverflow)?,
    );
    output.extend_from_slice(BINARY_MAGIC);
    output.extend_from_slice(&data.version.to_le_bytes());
    output.push(0); // kind: activation tensor
    output.push(match data.signedness {
        Signedness::Signed => 0,
        Signedness::Unsigned => 1,
    });
    output.push(rank);
    let axis = match data.axis {
        Some(axis) => u16::try_from(axis).map_err(|_| InputError::InvalidAxis {
            axis,
            rank: data.shape.len(),
        })?,
        None => u16::MAX,
    };
    output.extend_from_slice(&axis.to_le_bytes());
    output.extend_from_slice(&budget.to_le_bytes());
    output.extend_from_slice(&count.to_le_bytes());
    for dimension in &data.shape {
        output.extend_from_slice(
            &u64::try_from(*dimension)
                .map_err(|_| InputError::LengthOverflow)?
                .to_le_bytes(),
        );
    }
    for value in &data.values {
        output.extend_from_slice(&value.to_le_bytes());
    }
    Ok(output)
}

/// Decode one bounded activation tensor from the compact AQCB format.
pub fn decode_binary(input: &[u8]) -> Result<ActivationData, InputError> {
    if input.len() < ACTIVATION_BINARY_HEADER_LEN {
        return Err(InputError::TruncatedBinary);
    }
    if &input[..4] != BINARY_MAGIC {
        return Err(InputError::BadMagic);
    }
    let version = u16::from_le_bytes([input[4], input[5]]);
    if version != SCHEMA_VERSION {
        return Err(InputError::UnsupportedVersion(version));
    }
    if input[6] != 0 {
        return Err(InputError::InvalidKind(input[6]));
    }
    let signedness = match input[7] {
        0 => Signedness::Signed,
        1 => Signedness::Unsigned,
        other => return Err(InputError::InvalidSignedness(other)),
    };
    let rank = usize::from(input[8]);
    if !(1..=MAX_RANK).contains(&rank) {
        return Err(InputError::InvalidRank(rank));
    }
    let axis_raw = u16::from_le_bytes([input[9], input[10]]);
    let axis = if axis_raw == u16::MAX {
        None
    } else {
        Some(usize::from(axis_raw))
    };
    let sample_budget_u64 = read_u64(input, 11)?;
    let count_u64 = read_u64(input, 19)?;
    let sample_budget =
        usize::try_from(sample_budget_u64).map_err(|_| InputError::LengthOverflow)?;
    let count = usize::try_from(count_u64).map_err(|_| InputError::LengthOverflow)?;
    validate_metadata(version, &vec![1; rank], axis, sample_budget)?;
    if count > sample_budget || count > MAX_VALUES {
        return Err(InputError::SampleBudgetExceeded {
            budget: sample_budget,
            actual: count,
        });
    }

    let dimensions_end = ACTIVATION_BINARY_HEADER_LEN
        .checked_add(rank.checked_mul(8).ok_or(InputError::LengthOverflow)?)
        .ok_or(InputError::LengthOverflow)?;
    let payload_len = count.checked_mul(4).ok_or(InputError::LengthOverflow)?;
    let expected_len = dimensions_end
        .checked_add(payload_len)
        .ok_or(InputError::LengthOverflow)?;
    if input.len() < expected_len {
        return Err(InputError::TruncatedBinary);
    }
    if input.len() > expected_len {
        return Err(InputError::TrailingBinaryData);
    }

    let mut shape = Vec::with_capacity(rank);
    for dimension_index in 0..rank {
        let offset = ACTIVATION_BINARY_HEADER_LEN + dimension_index * 8;
        let dimension_u64 = read_u64(input, offset)?;
        let dimension = usize::try_from(dimension_u64).map_err(|_| InputError::ShapeTooLarge)?;
        shape.push(dimension);
    }
    validate_metadata(version, &shape, axis, sample_budget)?;

    let mut values = Vec::with_capacity(count);
    for index in 0..count {
        let offset = dimensions_end + index * 4;
        let bits = u32::from_le_bytes([
            input[offset],
            input[offset + 1],
            input[offset + 2],
            input[offset + 3],
        ]);
        values.push(f32::from_bits(bits));
    }
    let data = ActivationData {
        version,
        shape,
        axis,
        signedness,
        sample_budget,
        values,
    };
    data.validate()?;
    Ok(data)
}

/// Encode a histogram using the AQCB version-1 histogram kind. The header is
/// `AQCB`, version, kind=1, signedness, rank, axis, sample budget, bin count,
/// min/max f32, count length, dimensions, then u64 bin counts (all LE).
pub fn encode_histogram_binary(data: &HistogramData) -> Result<Vec<u8>, InputError> {
    data.validate()?;
    let rank =
        u8::try_from(data.shape.len()).map_err(|_| InputError::InvalidRank(data.shape.len()))?;
    let count_len = u64::try_from(data.counts.len()).map_err(|_| InputError::LengthOverflow)?;
    let budget = u64::try_from(data.sample_budget).map_err(|_| InputError::LengthOverflow)?;
    let bins = u64::try_from(data.bins).map_err(|_| InputError::LengthOverflow)?;
    let mut output = Vec::with_capacity(
        HISTOGRAM_BINARY_HEADER_LEN
            .checked_add(data.shape.len() * 8)
            .and_then(|size| size.checked_add(data.counts.len() * 8))
            .ok_or(InputError::LengthOverflow)?,
    );
    output.extend_from_slice(BINARY_MAGIC);
    output.extend_from_slice(&data.version.to_le_bytes());
    output.push(1); // kind: histogram
    output.push(match data.signedness {
        Signedness::Signed => 0,
        Signedness::Unsigned => 1,
    });
    output.push(rank);
    let axis = match data.axis {
        Some(axis) => u16::try_from(axis).map_err(|_| InputError::InvalidAxis {
            axis,
            rank: data.shape.len(),
        })?,
        None => u16::MAX,
    };
    output.extend_from_slice(&axis.to_le_bytes());
    output.extend_from_slice(&budget.to_le_bytes());
    output.extend_from_slice(&bins.to_le_bytes());
    output.extend_from_slice(&data.min.to_le_bytes());
    output.extend_from_slice(&data.max.to_le_bytes());
    output.extend_from_slice(&count_len.to_le_bytes());
    for dimension in &data.shape {
        output.extend_from_slice(
            &u64::try_from(*dimension)
                .map_err(|_| InputError::LengthOverflow)?
                .to_le_bytes(),
        );
    }
    for count in &data.counts {
        output.extend_from_slice(&count.to_le_bytes());
    }
    Ok(output)
}

/// Decode a bounded AQCB version-1 histogram.
pub fn decode_histogram_binary(input: &[u8]) -> Result<HistogramData, InputError> {
    if input.len() < HISTOGRAM_BINARY_HEADER_LEN {
        return Err(InputError::TruncatedBinary);
    }
    if &input[..4] != BINARY_MAGIC {
        return Err(InputError::BadMagic);
    }
    let version = u16::from_le_bytes([input[4], input[5]]);
    if version != SCHEMA_VERSION {
        return Err(InputError::UnsupportedVersion(version));
    }
    if input[6] != 1 {
        return Err(InputError::InvalidKind(input[6]));
    }
    let signedness = match input[7] {
        0 => Signedness::Signed,
        1 => Signedness::Unsigned,
        other => return Err(InputError::InvalidSignedness(other)),
    };
    let rank = usize::from(input[8]);
    if !(1..=MAX_RANK).contains(&rank) {
        return Err(InputError::InvalidRank(rank));
    }
    let axis_raw = u16::from_le_bytes([input[9], input[10]]);
    let axis = if axis_raw == u16::MAX {
        None
    } else {
        Some(usize::from(axis_raw))
    };
    let sample_budget =
        usize::try_from(read_u64(input, 11)?).map_err(|_| InputError::LengthOverflow)?;
    let bins = usize::try_from(read_u64(input, 19)?).map_err(|_| InputError::LengthOverflow)?;
    let min = f32::from_bits(read_u32(input, 27)?);
    let max = f32::from_bits(read_u32(input, 31)?);
    let count_len =
        usize::try_from(read_u64(input, 35)?).map_err(|_| InputError::LengthOverflow)?;
    if bins == 0 || bins > MAX_VALUES {
        return Err(InputError::InvalidBinCount(bins));
    }
    if count_len > MAX_VALUES {
        return Err(InputError::ShapeTooLarge);
    }
    validate_common_metadata(version, &vec![1; rank], axis, sample_budget)?;

    let dimensions_end = HISTOGRAM_BINARY_HEADER_LEN
        .checked_add(rank.checked_mul(8).ok_or(InputError::LengthOverflow)?)
        .ok_or(InputError::LengthOverflow)?;
    let counts_bytes = count_len.checked_mul(8).ok_or(InputError::LengthOverflow)?;
    let expected_len = dimensions_end
        .checked_add(counts_bytes)
        .ok_or(InputError::LengthOverflow)?;
    if input.len() < expected_len {
        return Err(InputError::TruncatedBinary);
    }
    if input.len() > expected_len {
        return Err(InputError::TrailingBinaryData);
    }
    let mut shape = Vec::with_capacity(rank);
    for dimension_index in 0..rank {
        let offset = HISTOGRAM_BINARY_HEADER_LEN + dimension_index * 8;
        let dimension =
            usize::try_from(read_u64(input, offset)?).map_err(|_| InputError::ShapeTooLarge)?;
        shape.push(dimension);
    }
    let mut counts = Vec::with_capacity(count_len);
    for index in 0..count_len {
        counts.push(read_u64(input, dimensions_end + index * 8)?);
    }
    let data = HistogramData {
        version,
        shape,
        axis,
        signedness,
        sample_budget,
        min,
        max,
        bins,
        counts,
    };
    data.validate()?;
    Ok(data)
}

fn validate_metadata(
    version: u16,
    shape: &[usize],
    axis: Option<usize>,
    sample_budget: usize,
) -> Result<(), InputError> {
    validate_common_metadata(version, shape, axis, sample_budget)?;
    let expected = checked_element_count(shape)?;
    if expected > sample_budget {
        return Err(InputError::SampleBudgetExceeded {
            budget: sample_budget,
            actual: expected,
        });
    }
    Ok(())
}

fn validate_common_metadata(
    version: u16,
    shape: &[usize],
    axis: Option<usize>,
    sample_budget: usize,
) -> Result<(), InputError> {
    if version != SCHEMA_VERSION {
        return Err(InputError::UnsupportedVersion(version));
    }
    if !(1..=MAX_RANK).contains(&shape.len()) {
        return Err(InputError::InvalidRank(shape.len()));
    }
    for (axis_index, dimension) in shape.iter().enumerate() {
        if *dimension == 0 {
            return Err(InputError::InvalidDimension { axis: axis_index });
        }
    }
    if let Some(axis_value) = axis {
        if axis_value >= shape.len() {
            return Err(InputError::InvalidAxis {
                axis: axis_value,
                rank: shape.len(),
            });
        }
    }
    if sample_budget == 0 || sample_budget > MAX_VALUES {
        return Err(InputError::InvalidSampleBudget(sample_budget));
    }
    Ok(())
}

fn validate_histogram(data: &HistogramData) -> Result<(), InputError> {
    if !data.min.is_finite() || !data.max.is_finite() || data.min >= data.max {
        return Err(InputError::Json(
            "histogram min and max must be finite and min < max".to_owned(),
        ));
    }
    if data.bins == 0 || data.bins > MAX_VALUES {
        return Err(InputError::InvalidBinCount(data.bins));
    }
    let channels = data.axis.map_or(1, |axis| data.shape[axis]);
    let expected = channels
        .checked_mul(data.bins)
        .ok_or(InputError::ShapeTooLarge)?;
    if expected > MAX_VALUES {
        return Err(InputError::ShapeTooLarge);
    }
    if data.counts.len() != expected {
        return Err(InputError::ShapeValueCount {
            expected,
            actual: data.counts.len(),
        });
    }
    let total = data.counts.iter().try_fold(0u64, |sum, count| {
        sum.checked_add(*count)
            .ok_or(InputError::SampleBudgetExceeded {
                budget: data.sample_budget,
                actual: usize::MAX,
            })
    })?;
    if total > data.sample_budget as u64 {
        return Err(InputError::SampleBudgetExceeded {
            budget: data.sample_budget,
            actual: usize::try_from(total).unwrap_or(usize::MAX),
        });
    }
    Ok(())
}

fn check_histogram_metadata(
    current: &HistogramData,
    next: &HistogramData,
    line: usize,
) -> Result<(), InputError> {
    let checks = [
        (current.version == next.version, "version"),
        (current.shape == next.shape, "shape"),
        (current.axis == next.axis, "axis"),
        (current.signedness == next.signedness, "signedness"),
        (current.sample_budget == next.sample_budget, "sample_budget"),
        (current.min.to_bits() == next.min.to_bits(), "min"),
        (current.max.to_bits() == next.max.to_bits(), "max"),
        (current.bins == next.bins, "bins"),
        (current.counts.len() == next.counts.len(), "counts length"),
    ];
    if let Some((_, field)) = checks.iter().find(|(matches, _)| !matches) {
        return Err(InputError::MixedMetadata { line, field });
    }
    Ok(())
}

fn checked_element_count(shape: &[usize]) -> Result<usize, InputError> {
    let count = shape.iter().try_fold(1usize, |product, dimension| {
        product
            .checked_mul(*dimension)
            .ok_or(InputError::ShapeTooLarge)
    })?;
    if count > MAX_VALUES {
        return Err(InputError::ShapeTooLarge);
    }
    Ok(count)
}

fn validate_values(values: &[f32], sample_budget: usize) -> Result<(), InputError> {
    if values.len() > sample_budget {
        return Err(InputError::SampleBudgetExceeded {
            budget: sample_budget,
            actual: values.len(),
        });
    }
    if values.len() > MAX_VALUES {
        return Err(InputError::SampleBudgetExceeded {
            budget: MAX_VALUES,
            actual: values.len(),
        });
    }
    if let Some(index) = values.iter().position(|value| !value.is_finite()) {
        return Err(InputError::NonFiniteValue { index });
    }
    Ok(())
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    line: &mut Vec<u8>,
    total_bytes: &mut usize,
) -> Result<bool, InputError> {
    line.clear();
    loop {
        let (consumed, finished, file_len) = {
            let available = reader
                .fill_buf()
                .map_err(|error| InputError::Io(error.to_string()))?;
            if available.is_empty() {
                return Ok(!line.is_empty());
            }
            let newline = available.iter().position(|byte| *byte == b'\n');
            let chunk_len = newline.unwrap_or(available.len());
            let line_len = line
                .len()
                .checked_add(chunk_len)
                .ok_or(InputError::LengthOverflow)?;
            let consumed = chunk_len + usize::from(newline.is_some());
            let file_len = total_bytes
                .checked_add(consumed)
                .ok_or(InputError::LengthOverflow)?;
            if line_len > MAX_JSONL_BYTES || file_len > MAX_JSONL_BYTES {
                return Err(InputError::Json(format!(
                    "JSONL input exceeds the {MAX_JSONL_BYTES}-byte bound"
                )));
            }
            line.extend_from_slice(&available[..chunk_len]);
            (consumed, newline.is_some(), file_len)
        };
        reader.consume(consumed);
        *total_bytes = file_len;
        if finished {
            return Ok(true);
        }
    }
}

fn read_u64(input: &[u8], offset: usize) -> Result<u64, InputError> {
    let bytes = input
        .get(offset..offset + 8)
        .ok_or(InputError::TruncatedBinary)?;
    Ok(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

fn read_u32(input: &[u8], offset: usize) -> Result<u32, InputError> {
    let bytes = input
        .get(offset..offset + 4)
        .ok_or(InputError::TruncatedBinary)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[cfg(test)]
mod tests {
    use super::{
        decode_binary, decode_histogram_binary, encode_binary, encode_histogram_binary,
        parse_histogram_jsonl, parse_jsonl, write_histogram_jsonl, write_jsonl_chunked,
        ActivationData, HistogramData, InputError, Signedness, SCHEMA_VERSION,
    };
    use std::io::Cursor;

    #[test]
    fn activation_jsonl_chunks_and_binary_round_trip() {
        let data = ActivationData {
            version: SCHEMA_VERSION,
            shape: vec![2],
            axis: None,
            signedness: Signedness::Signed,
            sample_budget: 2,
            values: vec![-0.5, 1.25],
        };
        let mut jsonl = Vec::new();
        write_jsonl_chunked(&mut jsonl, &data, 1).unwrap();
        assert_eq!(parse_jsonl(Cursor::new(jsonl)).unwrap(), data);

        let binary = encode_binary(&data).unwrap();
        assert_eq!(decode_binary(&binary).unwrap(), data);
        assert_eq!(
            decode_binary(&binary[..binary.len() - 1]),
            Err(InputError::TruncatedBinary)
        );
    }

    #[test]
    fn histogram_jsonl_chunks_merge_and_binary_is_bounded() {
        let part = HistogramData {
            version: SCHEMA_VERSION,
            shape: vec![2],
            axis: Some(0),
            signedness: Signedness::Signed,
            sample_budget: 5,
            min: -1.0,
            max: 1.0,
            bins: 2,
            counts: vec![1, 0, 1, 0],
        };
        let mut jsonl = Vec::new();
        write_histogram_jsonl(&mut jsonl, &part).unwrap();
        write_histogram_jsonl(&mut jsonl, &part).unwrap();
        let mut expected = part.clone();
        expected.counts = vec![2, 0, 2, 0];
        assert_eq!(
            parse_histogram_jsonl(Cursor::new(&jsonl)).unwrap(),
            expected
        );

        let binary = encode_histogram_binary(&expected).unwrap();
        assert_eq!(decode_histogram_binary(&binary).unwrap(), expected);

        let mut over_budget = jsonl.clone();
        write_histogram_jsonl(&mut over_budget, &part).unwrap();
        assert!(matches!(
            parse_histogram_jsonl(Cursor::new(over_budget)),
            Err(InputError::SampleBudgetExceeded { .. })
        ));
    }
}
