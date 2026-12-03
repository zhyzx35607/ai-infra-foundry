use std::fmt;

const MAX_BIT_WIDTH: u8 = 32;
const MIN_RLE_RUN: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    InvalidBitWidth(u8),
    ValueOutOfRange { value: u32, bit_width: u8 },
    TruncatedHeader,
    VarintOverflow,
    NonCanonicalVarint,
    InvalidRunHeader,
    TruncatedRleValue,
    TruncatedBitPackedRun,
    InvalidRunLength,
    ExpectedValueCount { expected: usize, actual: usize },
    ValueLimitExceeded { requested: usize, limit: usize },
    InvalidLevelFrame,
    InvalidDictionaryStream,
    TrailingFrameData,
    FrameTooLarge,
    AllocationFailed,
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBitWidth(width) => write!(f, "bit width {width} is outside 0..=32"),
            Self::ValueOutOfRange { value, bit_width } => {
                write!(f, "value {value} does not fit in {bit_width} bits")
            }
            Self::TruncatedHeader => f.write_str("truncated run header"),
            Self::VarintOverflow => f.write_str("unsigned varint overflows 64 bits"),
            Self::NonCanonicalVarint => f.write_str("non-canonical unsigned varint"),
            Self::InvalidRunHeader => f.write_str("run header encodes an empty run"),
            Self::TruncatedRleValue => f.write_str("truncated repeated-run value"),
            Self::TruncatedBitPackedRun => f.write_str("truncated bit-packed run"),
            Self::InvalidRunLength => f.write_str("run length overflows the supported size"),
            Self::ExpectedValueCount { expected, actual } => {
                write!(f, "expected {expected} values, decoded {actual}")
            }
            Self::ValueLimitExceeded { requested, limit } => {
                write!(
                    f,
                    "run requests {requested} values beyond decode limit {limit}"
                )
            }
            Self::InvalidLevelFrame => f.write_str("invalid length-prefixed level payload"),
            Self::InvalidDictionaryStream => f.write_str("invalid dictionary-index stream"),
            Self::TrailingFrameData => f.write_str("unconsumed bytes inside framed payload"),
            Self::FrameTooLarge => f.write_str("encoded level payload exceeds u32 framing limit"),
            Self::AllocationFailed => f.write_str("unable to reserve bounded decode output"),
        }
    }
}

impl std::error::Error for CodecError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeResult {
    pub values: Vec<u32>,
    /// Number of bytes consumed from the supplied byte slice.
    pub consumed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictionaryDecodeResult {
    pub values: Vec<u32>,
    pub consumed: usize,
    pub bit_width: u8,
}

/// Incrementally accepts values and emits a deterministic hybrid payload at finish.
/// The declared count prevents accidental truncation or overproduction by callers.
pub struct HybridEncoder {
    bit_width: u8,
    expected_values: usize,
    values_seen: usize,
    output: Vec<u8>,
    literals: Vec<u32>,
    candidate_value: Option<u32>,
    candidate_count: usize,
}

impl HybridEncoder {
    pub fn new(bit_width: u8, expected_values: usize) -> Result<Self, CodecError> {
        validate_width(bit_width)?;
        Ok(Self {
            bit_width,
            expected_values,
            values_seen: 0,
            output: Vec::new(),
            literals: Vec::new(),
            candidate_value: None,
            candidate_count: 0,
        })
    }

    pub fn push(&mut self, values: &[u32]) -> Result<(), CodecError> {
        let new_len = self
            .values_seen
            .checked_add(values.len())
            .ok_or(CodecError::InvalidRunLength)?;
        if new_len > self.expected_values {
            return Err(CodecError::ExpectedValueCount {
                expected: self.expected_values,
                actual: new_len,
            });
        }
        for &value in values {
            validate_value(value, self.bit_width)?;
        }
        for &value in values {
            self.accept(value)?;
        }
        self.values_seen = new_len;
        Ok(())
    }

    pub fn finish(mut self) -> Result<Vec<u8>, CodecError> {
        if self.values_seen != self.expected_values {
            return Err(CodecError::ExpectedValueCount {
                expected: self.expected_values,
                actual: self.values_seen,
            });
        }
        self.finish_candidate()?;
        emit_literals(&mut self.literals, self.bit_width, &mut self.output)?;
        Ok(self.output)
    }

    fn accept(&mut self, value: u32) -> Result<(), CodecError> {
        match self.candidate_value {
            None => {
                self.candidate_value = Some(value);
                self.candidate_count = 1;
            }
            Some(candidate) if candidate == value => {
                self.candidate_count = self
                    .candidate_count
                    .checked_add(1)
                    .ok_or(CodecError::InvalidRunLength)?;
            }
            Some(_) => {
                self.finish_candidate()?;
                self.candidate_value = Some(value);
                self.candidate_count = 1;
            }
        }
        Ok(())
    }

    fn finish_candidate(&mut self) -> Result<(), CodecError> {
        let Some(value) = self.candidate_value.take() else {
            return Ok(());
        };
        let count = std::mem::take(&mut self.candidate_count);
        let misalignment = self.literals.len() % 8;
        let to_boundary = if misalignment == 0 {
            0
        } else {
            8 - misalignment
        };
        if count >= MIN_RLE_RUN + to_boundary {
            self.literals
                .extend(std::iter::repeat_n(value, to_boundary));
            emit_aligned_literals(&mut self.literals, self.bit_width, &mut self.output)?;
            emit_rle(value, count - to_boundary, self.bit_width, &mut self.output)?;
        } else {
            self.literals.extend(std::iter::repeat_n(value, count));
            self.flush_full_literals()?;
        }
        Ok(())
    }

    fn flush_full_literals(&mut self) -> Result<(), CodecError> {
        while self.literals.len() >= 512 {
            emit_packed_groups(&self.literals[..512], self.bit_width, &mut self.output)?;
            self.literals.drain(..512);
        }
        Ok(())
    }
}

/// Encode a raw RLE/bit-packed hybrid payload.
pub fn encode_raw(values: &[u32], bit_width: u8) -> Result<Vec<u8>, CodecError> {
    let mut encoder = HybridEncoder::new(bit_width, values.len())?;
    encoder.push(values)?;
    encoder.finish()
}

/// Decode a raw hybrid payload. With an expected count, the last bit-packed group may
/// contain up to seven ignored padding values; repeated runs may never overrun it.
pub fn decode_raw(
    input: &[u8],
    bit_width: u8,
    expected_values: Option<usize>,
    max_values: usize,
) -> Result<DecodeResult, CodecError> {
    validate_width(bit_width)?;
    if let Some(expected) = expected_values {
        if expected > max_values {
            return Err(CodecError::ValueLimitExceeded {
                requested: expected,
                limit: max_values,
            });
        }
        if expected == 0 {
            return Ok(DecodeResult {
                values: Vec::new(),
                consumed: 0,
            });
        }
    }

    let mut values = Vec::new();
    let mut offset = 0usize;
    while offset < input.len() && expected_values.is_none_or(|n| values.len() < n) {
        let header = read_header(input, &mut offset)?;
        if header == 0 {
            return Err(CodecError::InvalidRunHeader);
        }
        let remaining = expected_values.map(|n| n - values.len());
        if header & 1 == 0 {
            let run_len = usize::try_from(header >> 1).map_err(|_| CodecError::InvalidRunLength)?;
            if run_len == 0 {
                return Err(CodecError::InvalidRunHeader);
            }
            ensure_limit(values.len(), run_len, max_values)?;
            if remaining.is_some_and(|left| run_len > left) {
                return Err(CodecError::ExpectedValueCount {
                    expected: expected_values.unwrap_or(0),
                    actual: values.len().saturating_add(run_len),
                });
            }
            let bytes_per_value = usize::from(bit_width.div_ceil(8));
            let end = offset
                .checked_add(bytes_per_value)
                .ok_or(CodecError::InvalidRunLength)?;
            let encoded = input
                .get(offset..end)
                .ok_or(CodecError::TruncatedRleValue)?;
            let mut value = 0u32;
            for (byte_index, byte) in encoded.iter().enumerate() {
                value |= u32::from(*byte) << (byte_index * 8);
            }
            validate_value(value, bit_width)?;
            values
                .try_reserve(run_len)
                .map_err(|_| CodecError::AllocationFailed)?;
            values.resize(values.len() + run_len, value);
            offset = end;
        } else {
            let groups = usize::try_from(header >> 1).map_err(|_| CodecError::InvalidRunLength)?;
            if groups == 0 {
                return Err(CodecError::InvalidRunHeader);
            }
            let run_len = groups.checked_mul(8).ok_or(CodecError::InvalidRunLength)?;
            let to_emit = remaining.map_or(run_len, |left| run_len.min(left));
            if let Some(left) = remaining {
                if run_len > left.saturating_add(7) {
                    return Err(CodecError::ExpectedValueCount {
                        expected: expected_values.unwrap_or(0),
                        actual: values.len().saturating_add(run_len),
                    });
                }
            }
            ensure_limit(values.len(), to_emit, max_values)?;
            let byte_len = groups
                .checked_mul(usize::from(bit_width))
                .ok_or(CodecError::InvalidRunLength)?;
            let end = offset
                .checked_add(byte_len)
                .ok_or(CodecError::InvalidRunLength)?;
            let packed = input
                .get(offset..end)
                .ok_or(CodecError::TruncatedBitPackedRun)?;
            values
                .try_reserve(to_emit)
                .map_err(|_| CodecError::AllocationFailed)?;
            unpack_values(packed, bit_width, to_emit, &mut values)?;
            offset = end;
        }
    }

    if let Some(expected) = expected_values {
        if values.len() != expected {
            return Err(CodecError::ExpectedValueCount {
                expected,
                actual: values.len(),
            });
        }
    }
    Ok(DecodeResult {
        values,
        consumed: offset,
    })
}

/// Encode levels using Parquet's four-byte little-endian payload-length prefix.
pub fn encode_levels(values: &[u32], bit_width: u8) -> Result<Vec<u8>, CodecError> {
    let raw = encode_raw(values, bit_width)?;
    let length = u32::try_from(raw.len()).map_err(|_| CodecError::FrameTooLarge)?;
    let mut out = Vec::with_capacity(4 + raw.len());
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&raw);
    Ok(out)
}

/// Decode a length-prefixed level payload and require the framed body to be fully consumed.
pub fn decode_levels(
    input: &[u8],
    bit_width: u8,
    expected_values: Option<usize>,
    max_values: usize,
) -> Result<DecodeResult, CodecError> {
    if input.len() < 4 {
        return Err(CodecError::InvalidLevelFrame);
    }
    let frame_len = u32::from_le_bytes(input[..4].try_into().expect("four-byte prefix")) as usize;
    let end = 4usize
        .checked_add(frame_len)
        .ok_or(CodecError::InvalidLevelFrame)?;
    let payload = input.get(4..end).ok_or(CodecError::InvalidLevelFrame)?;
    let mut result = decode_raw(payload, bit_width, expected_values, max_values)?;
    if result.consumed != payload.len() {
        return Err(CodecError::TrailingFrameData);
    }
    result.consumed += 4;
    Ok(result)
}

/// Encode dictionary indices as the leading bit-width byte followed by a hybrid payload.
pub fn encode_dictionary_indices(values: &[u32], bit_width: u8) -> Result<Vec<u8>, CodecError> {
    let raw = encode_raw(values, bit_width)?;
    let mut out = Vec::with_capacity(1 + raw.len());
    out.push(bit_width);
    out.extend_from_slice(&raw);
    Ok(out)
}

/// Decode a dictionary-index stream whose first byte carries its bit width.
pub fn decode_dictionary_indices(
    input: &[u8],
    expected_values: Option<usize>,
    max_values: usize,
) -> Result<DictionaryDecodeResult, CodecError> {
    let (&bit_width, payload) = input
        .split_first()
        .ok_or(CodecError::InvalidDictionaryStream)?;
    validate_width(bit_width)?;
    let decoded = decode_raw(payload, bit_width, expected_values, max_values)?;
    Ok(DictionaryDecodeResult {
        values: decoded.values,
        consumed: decoded.consumed + 1,
        bit_width,
    })
}

fn validate_width(bit_width: u8) -> Result<(), CodecError> {
    if bit_width > MAX_BIT_WIDTH {
        return Err(CodecError::InvalidBitWidth(bit_width));
    }
    Ok(())
}

fn validate_value(value: u32, bit_width: u8) -> Result<(), CodecError> {
    if bit_width == 0 {
        if value != 0 {
            return Err(CodecError::ValueOutOfRange { value, bit_width });
        }
    } else if bit_width < 32 && value >= (1u32 << bit_width) {
        return Err(CodecError::ValueOutOfRange { value, bit_width });
    }
    Ok(())
}

fn ensure_limit(current: usize, additional: usize, limit: usize) -> Result<(), CodecError> {
    let requested = current
        .checked_add(additional)
        .ok_or(CodecError::InvalidRunLength)?;
    if requested > limit {
        return Err(CodecError::ValueLimitExceeded { requested, limit });
    }
    Ok(())
}

fn read_header(input: &[u8], offset: &mut usize) -> Result<u64, CodecError> {
    let mut value = 0u64;
    for index in 0..10 {
        let byte = *input.get(*offset).ok_or(CodecError::TruncatedHeader)?;
        *offset += 1;
        if index == 9 && byte & 0xfe != 0 {
            return Err(CodecError::VarintOverflow);
        }
        value |= u64::from(byte & 0x7f) << (index * 7);
        if byte & 0x80 == 0 {
            if index > 0 && byte == 0 {
                return Err(CodecError::NonCanonicalVarint);
            }
            return Ok(value);
        }
    }
    Err(CodecError::VarintOverflow)
}

fn write_varint(mut value: u64, output: &mut Vec<u8>) {
    while value >= 0x80 {
        output.push((value as u8) | 0x80);
        value >>= 7;
    }
    output.push(value as u8);
}

fn pack_values(values: &[u32], bit_width: u8, output: &mut Vec<u8>) {
    if bit_width == 0 {
        return;
    }
    let total_bits = values.len() * usize::from(bit_width);
    let byte_start = output.len();
    output.resize(byte_start + total_bits.div_ceil(8), 0);
    for (index, value) in values.iter().enumerate() {
        let start_bit = index * usize::from(bit_width);
        for bit in 0..usize::from(bit_width) {
            if value & (1u32 << bit) != 0 {
                let target = start_bit + bit;
                output[byte_start + target / 8] |= 1 << (target % 8);
            }
        }
    }
}

fn unpack_values(
    packed: &[u8],
    bit_width: u8,
    count: usize,
    output: &mut Vec<u32>,
) -> Result<(), CodecError> {
    if bit_width == 0 {
        output.resize(output.len() + count, 0);
        return Ok(());
    }
    for index in 0..count {
        let start_bit = index
            .checked_mul(usize::from(bit_width))
            .ok_or(CodecError::InvalidRunLength)?;
        let mut value = 0u32;
        for bit in 0..usize::from(bit_width) {
            let source = start_bit + bit;
            if (packed[source / 8] >> (source % 8)) & 1 != 0 {
                value |= 1u32 << bit;
            }
        }
        output.push(value);
    }
    Ok(())
}

fn emit_literals(
    literals: &mut Vec<u32>,
    bit_width: u8,
    output: &mut Vec<u8>,
) -> Result<(), CodecError> {
    if literals.is_empty() {
        return Ok(());
    }
    let groups = literals.len().div_ceil(8);
    let header = u64::try_from(groups)
        .map_err(|_| CodecError::InvalidRunLength)?
        .checked_mul(2)
        .and_then(|value| value.checked_add(1))
        .ok_or(CodecError::InvalidRunLength)?;
    write_varint(header, output);
    let actual_len = literals.len();
    literals.resize(groups * 8, 0);
    pack_values(literals, bit_width, output);
    literals.clear();
    debug_assert!(actual_len <= groups * 8);
    Ok(())
}

fn emit_aligned_literals(
    literals: &mut Vec<u32>,
    bit_width: u8,
    output: &mut Vec<u8>,
) -> Result<(), CodecError> {
    if literals.is_empty() {
        return Ok(());
    }
    if !literals.len().is_multiple_of(8) {
        return Err(CodecError::InvalidRunLength);
    }
    emit_packed_groups(literals, bit_width, output)?;
    literals.clear();
    Ok(())
}

fn emit_packed_groups(
    values: &[u32],
    bit_width: u8,
    output: &mut Vec<u8>,
) -> Result<(), CodecError> {
    if values.is_empty() || !values.len().is_multiple_of(8) {
        return Err(CodecError::InvalidRunLength);
    }
    let groups = values.len() / 8;
    let header = u64::try_from(groups)
        .map_err(|_| CodecError::InvalidRunLength)?
        .checked_mul(2)
        .and_then(|value| value.checked_add(1))
        .ok_or(CodecError::InvalidRunLength)?;
    write_varint(header, output);
    pack_values(values, bit_width, output);
    Ok(())
}

fn emit_rle(
    value: u32,
    run_len: usize,
    bit_width: u8,
    output: &mut Vec<u8>,
) -> Result<(), CodecError> {
    let header = u64::try_from(run_len)
        .map_err(|_| CodecError::InvalidRunLength)?
        .checked_mul(2)
        .ok_or(CodecError::InvalidRunLength)?;
    write_varint(header, output);
    let byte_count = usize::from(bit_width.div_ceil(8));
    output.extend_from_slice(&value.to_le_bytes()[..byte_count]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_width_boundaries_and_mixed_runs() {
        for width in [0, 1, 7, 8, 17, 31, 32] {
            let mask = if width == 32 {
                u32::MAX
            } else if width == 0 {
                0
            } else {
                (1u32 << width) - 1
            };
            let mut values = vec![0; 11];
            values.extend((0..23).map(|index| (index as u32 * 17) & mask));
            if width != 0 {
                values.extend(std::iter::repeat_n(mask, 10));
            }
            let encoded = encode_raw(&values, width).unwrap();
            let decoded = decode_raw(&encoded, width, Some(values.len()), values.len()).unwrap();
            assert_eq!(decoded.values, values);
            assert_eq!(decoded.consumed, encoded.len());
        }
    }

    #[test]
    fn expected_count_ignores_only_final_group_padding() {
        let encoded = encode_raw(&[1, 0, 1], 1).unwrap();
        let decoded = decode_raw(&encoded, 1, Some(3), 3).unwrap();
        assert_eq!(decoded.values, [1, 0, 1]);
        assert_eq!(decoded.consumed, encoded.len());
        assert!(matches!(
            decode_raw(&[0x03], 1, Some(1), 8),
            Err(CodecError::TruncatedBitPackedRun)
        ));
    }

    #[test]
    fn streaming_encoder_enforces_declared_count_and_value_range() {
        let mut encoder = HybridEncoder::new(3, 2).unwrap();
        encoder.push(&[2]).unwrap();
        assert!(matches!(
            encoder.push(&[3, 4]),
            Err(CodecError::ExpectedValueCount { .. })
        ));
        encoder.push(&[7]).unwrap();
        assert!(encoder.finish().is_ok());
        assert!(matches!(
            encode_raw(&[8], 3),
            Err(CodecError::ValueOutOfRange { .. })
        ));
        assert!(matches!(
            HybridEncoder::new(1, 1).unwrap().finish(),
            Err(CodecError::ExpectedValueCount {
                expected: 1,
                actual: 0
            })
        ));
    }

    #[test]
    fn streaming_chunks_encode_independently_of_push_boundaries() {
        let mut values = (0..1200)
            .map(|index| (index * 7 % 16) as u32)
            .collect::<Vec<_>>();
        values.extend(std::iter::repeat_n(15, 40));
        let expected = encode_raw(&values, 4).unwrap();
        let mut encoder = HybridEncoder::new(4, values.len()).unwrap();
        for (index, chunk) in values.chunks(13).enumerate() {
            encoder.push(chunk).unwrap();
            assert!(encoder.literals.len() < 512);
            if index >= 40 {
                assert!(!encoder.output.is_empty());
            }
        }
        let streamed = encoder.finish().unwrap();
        assert_eq!(streamed, expected);
        assert_eq!(
            decode_raw(&streamed, 4, Some(values.len()), values.len())
                .unwrap()
                .values,
            values
        );
    }

    #[test]
    fn framing_apis_round_trip_and_report_consumption() {
        let values = [0, 3, 6, 6, 6, 6, 6, 6, 6, 6, 2];
        let levels = encode_levels(&values, 3).unwrap();
        assert_eq!(
            decode_levels(&levels, 3, Some(values.len()), values.len())
                .unwrap()
                .values,
            values
        );
        let indices = encode_dictionary_indices(&values, 3).unwrap();
        let decoded =
            decode_dictionary_indices(&indices, Some(values.len()), values.len()).unwrap();
        assert_eq!(decoded.values, values);
        assert_eq!(decoded.bit_width, 3);
        assert_eq!(decoded.consumed, indices.len());
    }

    #[test]
    fn malformed_headers_and_runs_fail_with_bounded_errors() {
        assert!(matches!(
            decode_raw(&[0x80], 1, None, 64),
            Err(CodecError::TruncatedHeader)
        ));
        assert!(matches!(
            decode_raw(&[0xff; 10], 1, None, 64),
            Err(CodecError::VarintOverflow)
        ));
        assert!(matches!(
            decode_raw(&[0], 1, None, 64),
            Err(CodecError::InvalidRunHeader)
        ));
        assert!(matches!(
            decode_raw(&[0x22, 0], 1, None, 16),
            Err(CodecError::ValueLimitExceeded { .. })
        ));
    }
}
