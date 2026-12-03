//! Parquet-style hybrid RLE/bit-packed encoding for unsigned definition and
//! repetition levels.
//!
//! A run header is an unsigned varint. Even headers encode an RLE run length
//! in the upper bits, while odd headers encode a bit-packed group count. A
//! bit-packed group contains eight values and occupies exactly `bit_width`
//! bytes.

use std::fmt;

const MAX_BIT_WIDTH: u8 = 32;
const BIT_PACK_GROUP_SIZE: usize = 8;

/// Errors found while encoding or decoding a bounded hybrid level stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LevelCodecError {
    InvalidBitWidth(u8),
    ValueOutOfRange {
        index: usize,
        value: u32,
        bit_width: u8,
    },
    LengthTooLarge,
    TruncatedVarint {
        offset: usize,
    },
    VarintOverflow {
        offset: usize,
    },
    ZeroLengthRun {
        offset: usize,
    },
    TruncatedRleValue {
        offset: usize,
        expected: usize,
        available: usize,
    },
    RleValueOutOfRange {
        offset: usize,
        value: u32,
        bit_width: u8,
    },
    TruncatedBitPackedRun {
        offset: usize,
        expected: usize,
        available: usize,
    },
    RunExceedsValueCount {
        offset: usize,
        run_values: usize,
        remaining_values: usize,
    },
    UnexpectedTrailingInput {
        offset: usize,
        trailing_bytes: usize,
    },
    AllocationFailed {
        requested_values: usize,
    },
}

impl fmt::Display for LevelCodecError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBitWidth(width) => {
                write!(formatter, "bit width {width} is outside 0..={MAX_BIT_WIDTH}")
            }
            Self::ValueOutOfRange {
                index,
                value,
                bit_width,
            } => write!(
                formatter,
                "value {value} at index {index} does not fit in {bit_width} bits"
            ),
            Self::LengthTooLarge => write!(formatter, "level stream length exceeds hybrid header limits"),
            Self::TruncatedVarint { offset } => {
                write!(formatter, "truncated run header at byte offset {offset}")
            }
            Self::VarintOverflow { offset } => {
                write!(formatter, "run header overflows at byte offset {offset}")
            }
            Self::ZeroLengthRun { offset } => {
                write!(formatter, "zero-length run at byte offset {offset}")
            }
            Self::TruncatedRleValue {
                offset,
                expected,
                available,
            } => write!(
                formatter,
                "truncated RLE value at byte offset {offset}: expected {expected} bytes, found {available}"
            ),
            Self::RleValueOutOfRange {
                offset,
                value,
                bit_width,
            } => write!(
                formatter,
                "RLE value {value} at byte offset {offset} does not fit in {bit_width} bits"
            ),
            Self::TruncatedBitPackedRun {
                offset,
                expected,
                available,
            } => write!(
                formatter,
                "truncated bit-packed run at byte offset {offset}: expected {expected} bytes, found {available}"
            ),
            Self::RunExceedsValueCount {
                offset,
                run_values,
                remaining_values,
            } => write!(
                formatter,
                "run at byte offset {offset} contains {run_values} values with only {remaining_values} requested"
            ),
            Self::UnexpectedTrailingInput {
                offset,
                trailing_bytes,
            } => write!(
                formatter,
                "{trailing_bytes} trailing bytes after the requested values at byte offset {offset}"
            ),
            Self::AllocationFailed { requested_values } => write!(
                formatter,
                "could not reserve space for {requested_values} decoded values"
            ),
        }
    }
}

impl std::error::Error for LevelCodecError {}

/// Encodes unsigned level values into a Parquet hybrid RLE/bit-packed stream.
///
/// Repeated runs of at least eight values use RLE. Other values are bit-packed
/// in groups of eight, with zero-valued padding in the final group.
pub fn encode_hybrid(values: &[u32], bit_width: u8) -> Result<Vec<u8>, LevelCodecError> {
    validate_bit_width(bit_width)?;
    let max_value = max_value(bit_width);
    for (index, &value) in values.iter().enumerate() {
        if u64::from(value) > max_value {
            return Err(LevelCodecError::ValueOutOfRange {
                index,
                value,
                bit_width,
            });
        }
    }
    if values.len() > u32::MAX as usize {
        return Err(LevelCodecError::LengthTooLarge);
    }

    let mut encoded = Vec::new();
    let mut pending = Vec::new();
    let mut index = 0;
    while index < values.len() {
        let mut run_end = index + 1;
        while run_end < values.len() && values[run_end] == values[index] {
            run_end += 1;
        }

        let run_length = run_end - index;
        if run_length >= BIT_PACK_GROUP_SIZE {
            let fill_count =
                (BIT_PACK_GROUP_SIZE - pending.len() % BIT_PACK_GROUP_SIZE) % BIT_PACK_GROUP_SIZE;
            let fill_count = fill_count.min(run_length);
            pending.extend_from_slice(&values[index..index + fill_count]);
            index += fill_count;

            // Interior bit-packed runs must contain whole groups. Use values
            // from the following repeated run to complete the last group so
            // only the final stream run ever needs padding.
            encode_bitpacked(&pending, bit_width, &mut encoded)?;
            pending.clear();
            let remaining_run = run_end - index;
            if remaining_run >= BIT_PACK_GROUP_SIZE {
                write_varint((remaining_run as u64) << 1, &mut encoded);
                write_rle_value(values[index], bit_width, &mut encoded);
            } else {
                pending.extend_from_slice(&values[index..run_end]);
            }
            index = run_end;
        } else {
            pending.extend_from_slice(&values[index..run_end]);
            index = run_end;
        }
    }
    encode_bitpacked(&pending, bit_width, &mut encoded)?;
    Ok(encoded)
}

/// Decodes exactly `value_count` values, without allocating from untrusted run
/// headers. A final bit-packed run may contain up to seven padding values.
pub fn decode_hybrid(
    input: &[u8],
    bit_width: u8,
    value_count: usize,
) -> Result<Vec<u32>, LevelCodecError> {
    validate_bit_width(bit_width)?;
    let mut output = Vec::new();
    let mut input_offset = 0;

    while output.len() < value_count {
        let header_offset = input_offset;
        let header = read_varint(input, &mut input_offset)?;
        if header == 0 {
            return Err(LevelCodecError::ZeroLengthRun {
                offset: header_offset,
            });
        }

        let remaining = value_count - output.len();
        if header & 1 == 0 {
            let run_length =
                usize::try_from(header >> 1).map_err(|_| LevelCodecError::LengthTooLarge)?;
            if run_length > remaining {
                return Err(LevelCodecError::RunExceedsValueCount {
                    offset: header_offset,
                    run_values: run_length,
                    remaining_values: remaining,
                });
            }

            let value_offset = input_offset;
            let byte_width = usize::from(bit_width).div_ceil(8);
            let available = input.len().saturating_sub(input_offset);
            if available < byte_width {
                return Err(LevelCodecError::TruncatedRleValue {
                    offset: value_offset,
                    expected: byte_width,
                    available,
                });
            }
            let value = read_rle_value(input, input_offset, byte_width);
            input_offset += byte_width;
            if u64::from(value) > max_value(bit_width) {
                return Err(LevelCodecError::RleValueOutOfRange {
                    offset: value_offset,
                    value,
                    bit_width,
                });
            }
            output
                .try_reserve(run_length)
                .map_err(|_| LevelCodecError::AllocationFailed {
                    requested_values: run_length,
                })?;
            output.resize(output.len() + run_length, value);
        } else {
            let group_count =
                usize::try_from(header >> 1).map_err(|_| LevelCodecError::LengthTooLarge)?;
            if group_count == 0 {
                return Err(LevelCodecError::ZeroLengthRun {
                    offset: header_offset,
                });
            }
            let run_values = group_count
                .checked_mul(BIT_PACK_GROUP_SIZE)
                .ok_or(LevelCodecError::LengthTooLarge)?;
            if run_values > remaining.saturating_add(BIT_PACK_GROUP_SIZE - 1) {
                return Err(LevelCodecError::RunExceedsValueCount {
                    offset: header_offset,
                    run_values,
                    remaining_values: remaining,
                });
            }

            let run_bytes = group_count
                .checked_mul(usize::from(bit_width))
                .ok_or(LevelCodecError::LengthTooLarge)?;
            let available = input.len().saturating_sub(input_offset);
            if available < run_bytes {
                return Err(LevelCodecError::TruncatedBitPackedRun {
                    offset: input_offset,
                    expected: run_bytes,
                    available,
                });
            }
            decode_bitpacked(
                &input[input_offset..input_offset + run_bytes],
                bit_width,
                run_values,
                remaining,
                &mut output,
            )?;
            input_offset += run_bytes;
        }
    }

    if input_offset != input.len() {
        return Err(LevelCodecError::UnexpectedTrailingInput {
            offset: input_offset,
            trailing_bytes: input.len() - input_offset,
        });
    }
    Ok(output)
}

fn validate_bit_width(bit_width: u8) -> Result<(), LevelCodecError> {
    if bit_width > MAX_BIT_WIDTH {
        return Err(LevelCodecError::InvalidBitWidth(bit_width));
    }
    Ok(())
}

fn max_value(bit_width: u8) -> u64 {
    if bit_width == 0 {
        0
    } else {
        (1_u64 << bit_width) - 1
    }
}

fn encode_bitpacked(
    values: &[u32],
    bit_width: u8,
    output: &mut Vec<u8>,
) -> Result<(), LevelCodecError> {
    if values.is_empty() {
        return Ok(());
    }
    let rounded_len = values
        .len()
        .checked_add(BIT_PACK_GROUP_SIZE - 1)
        .ok_or(LevelCodecError::LengthTooLarge)?
        / BIT_PACK_GROUP_SIZE
        * BIT_PACK_GROUP_SIZE;
    let groups = rounded_len / BIT_PACK_GROUP_SIZE;
    let header = u64::try_from(groups)
        .ok()
        .and_then(|groups| groups.checked_mul(2))
        .and_then(|groups| groups.checked_add(1))
        .ok_or(LevelCodecError::LengthTooLarge)?;
    write_varint(header, output);

    let bytes_per_group = usize::from(bit_width);
    let packed_bytes = groups
        .checked_mul(bytes_per_group)
        .ok_or(LevelCodecError::LengthTooLarge)?;
    let start = output.len();
    let end = start
        .checked_add(packed_bytes)
        .ok_or(LevelCodecError::LengthTooLarge)?;
    output.resize(end, 0);
    for value_index in 0..rounded_len {
        let value = values.get(value_index).copied().unwrap_or(0);
        let group_offset = (value_index / BIT_PACK_GROUP_SIZE) * usize::from(bit_width);
        let value_offset = (value_index % BIT_PACK_GROUP_SIZE) * usize::from(bit_width);
        for bit in 0..usize::from(bit_width) {
            if value & (1_u32 << bit) != 0 {
                let destination_bit = value_offset + bit;
                let destination_byte = group_offset + destination_bit / 8;
                output[start + destination_byte] |= 1 << (destination_bit % 8);
            }
        }
    }
    Ok(())
}

fn decode_bitpacked(
    input: &[u8],
    bit_width: u8,
    run_values: usize,
    max_values: usize,
    output: &mut Vec<u32>,
) -> Result<(), LevelCodecError> {
    if bit_width == 0 {
        let count = run_values.min(max_values);
        output
            .try_reserve(count)
            .map_err(|_| LevelCodecError::AllocationFailed {
                requested_values: count,
            })?;
        output.resize(output.len() + count, 0);
        return Ok(());
    }

    let count = run_values.min(max_values);
    let base = output.len();
    output
        .try_reserve(count)
        .map_err(|_| LevelCodecError::AllocationFailed {
            requested_values: count,
        })?;
    for value_index in 0..count {
        let group_offset = (value_index / BIT_PACK_GROUP_SIZE) * usize::from(bit_width);
        let value_offset = (value_index % BIT_PACK_GROUP_SIZE) * usize::from(bit_width);
        let mut value = 0_u32;
        for bit in 0..usize::from(bit_width) {
            let source_bit = value_offset + bit;
            let source_byte = group_offset + source_bit / 8;
            if input[source_byte] & (1 << (source_bit % 8)) != 0 {
                value |= 1 << bit;
            }
        }
        output.push(value);
    }
    debug_assert_eq!(output.len(), base + count);
    Ok(())
}

fn write_rle_value(value: u32, bit_width: u8, output: &mut Vec<u8>) {
    let byte_width = usize::from(bit_width).div_ceil(8);
    for byte in 0..byte_width {
        output.push((value >> (byte * 8)) as u8);
    }
}

fn read_rle_value(input: &[u8], offset: usize, byte_width: usize) -> u32 {
    let mut value = 0_u32;
    for byte in 0..byte_width {
        value |= u32::from(input[offset + byte]) << (byte * 8);
    }
    value
}

fn write_varint(mut value: u64, output: &mut Vec<u8>) {
    while value >= 0x80 {
        output.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    output.push(value as u8);
}

fn read_varint(input: &[u8], offset: &mut usize) -> Result<u64, LevelCodecError> {
    let start = *offset;
    let mut value = 0_u64;
    for byte_index in 0..10 {
        let Some(&byte) = input.get(*offset) else {
            return Err(LevelCodecError::TruncatedVarint { offset: start });
        };
        *offset += 1;

        let payload = u64::from(byte & 0x7f);
        if byte_index == 9 && payload > 1 {
            return Err(LevelCodecError::VarintOverflow { offset: start });
        }
        value |= payload << (byte_index * 7);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(LevelCodecError::VarintOverflow { offset: start })
}

#[cfg(test)]
mod tests {
    use super::{decode_hybrid, encode_hybrid, LevelCodecError};

    #[test]
    fn round_trips_mixed_runs_at_level_widths() {
        for bit_width in 0..=5 {
            let max = if bit_width == 0 {
                0
            } else {
                (1_u32 << bit_width) - 1
            };
            let mut values = vec![0; 13];
            values.extend((0..19).map(|index| index as u32 & max));
            values.extend(vec![max; 21]);
            values.extend([1, 0, max, 2, 3, 1, 0].map(|value| value & max));
            let encoded = encode_hybrid(&values, bit_width).unwrap();
            assert_eq!(
                decode_hybrid(&encoded, bit_width, values.len()).unwrap(),
                values
            );
            if bit_width == 0 {
                let short_run = [0; 7];
                let encoded = encode_hybrid(&short_run, bit_width).unwrap();
                assert_eq!(
                    decode_hybrid(&encoded, bit_width, short_run.len()).unwrap(),
                    short_run
                );
            }
        }
    }

    #[test]
    fn reports_truncated_headers_and_payloads() {
        assert_eq!(
            decode_hybrid(&[0x80], 2, 1),
            Err(LevelCodecError::TruncatedVarint { offset: 0 })
        );
        assert_eq!(
            decode_hybrid(&[2], 2, 1),
            Err(LevelCodecError::TruncatedRleValue {
                offset: 1,
                expected: 1,
                available: 0,
            })
        );
        assert_eq!(
            decode_hybrid(&[3], 2, 1),
            Err(LevelCodecError::TruncatedBitPackedRun {
                offset: 1,
                expected: 2,
                available: 0,
            })
        );
        assert_eq!(
            decode_hybrid(&[1, 2, 1], 1, 1),
            Err(LevelCodecError::ZeroLengthRun { offset: 0 })
        );
    }

    #[test]
    fn rejects_runs_that_exceed_the_bounded_value_count() {
        assert!(matches!(
            decode_hybrid(&[4, 1], 1, 1),
            Err(LevelCodecError::RunExceedsValueCount { .. })
        ));
        assert!(matches!(
            decode_hybrid(&[5, 0], 1, 1),
            Err(LevelCodecError::RunExceedsValueCount { .. })
        ));
    }

    #[test]
    fn handles_multibyte_run_headers_and_full_width_values() {
        let repeated = vec![1; 65];
        let encoded = encode_hybrid(&repeated, 1).unwrap();
        assert_eq!(&encoded[..3], &[0x82, 0x01, 0x01]);
        assert_eq!(
            decode_hybrid(&encoded, 1, repeated.len()).unwrap(),
            repeated
        );

        let boundaries = [0, 1, 0x7fff_ffff, 0x8000_0000, u32::MAX, 17, 0, 9];
        let encoded = encode_hybrid(&boundaries, 32).unwrap();
        assert_eq!(
            decode_hybrid(&encoded, 32, boundaries.len()).unwrap(),
            boundaries
        );
    }

    #[test]
    fn keeps_short_bitpacked_prefix_aligned_before_rle() {
        let mut values = vec![1, 0, 1, 0, 1];
        values.extend([1; 8]);
        let encoded = encode_hybrid(&values, 1).unwrap();
        assert_eq!(decode_hybrid(&encoded, 1, values.len()).unwrap(), values);
    }
}
