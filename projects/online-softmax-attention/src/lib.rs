//! A portable CPU reference for tiled scaled dot-product attention.

mod allocation;
mod dense;

pub use dense::dense_attention;

use allocation::measure_scratch_allocations;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttentionShape {
    pub batch: usize,
    pub heads: usize,
    pub query_len: usize,
    pub key_len: usize,
    pub head_dim: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct AttentionInput<'a> {
    pub shape: AttentionShape,
    pub query: &'a [f32],
    pub key: &'a [f32],
    pub value: &'a [f32],
    pub query_lengths: &'a [usize],
    pub key_lengths: &'a [usize],
    pub causal: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KernelConfig {
    pub query_tile_size: usize,
    pub key_tile_size: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AttentionError {
    InvalidDimension(&'static str),
    BufferLength {
        name: &'static str,
        expected: usize,
        actual: usize,
    },
    SequenceLength {
        name: &'static str,
        batch: usize,
        length: usize,
        maximum: usize,
    },
    ZeroTileSize(&'static str),
    SizeOverflow,
}

impl fmt::Display for AttentionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimension(name) => write!(f, "{name} must be nonzero"),
            Self::BufferLength {
                name,
                expected,
                actual,
            } => write!(f, "{name} length is {actual}, expected {expected}"),
            Self::SequenceLength {
                name,
                batch,
                length,
                maximum,
            } => write!(
                f,
                "{name}[{batch}] is {length}, exceeding maximum {maximum}"
            ),
            Self::ZeroTileSize(name) => write!(f, "{name} must be nonzero"),
            Self::SizeOverflow => f.write_str("tensor size overflows usize"),
        }
    }
}

impl std::error::Error for AttentionError {}

#[derive(Debug)]
pub struct TiledOutput {
    pub values: Vec<f32>,
    /// Peak live bytes allocated while the tiled kernel owns temporary workspace.
    pub scratch_high_water_bytes: usize,
}

impl AttentionInput<'_> {
    pub(crate) fn validate(&self) -> Result<usize, AttentionError> {
        let shape = self.shape;
        for (name, value) in [
            ("batch", shape.batch),
            ("heads", shape.heads),
            ("head_dim", shape.head_dim),
        ] {
            if value == 0 {
                return Err(AttentionError::InvalidDimension(name));
            }
        }

        let query_elements = shape
            .batch
            .checked_mul(shape.heads)
            .and_then(|value| value.checked_mul(shape.query_len))
            .and_then(|value| value.checked_mul(shape.head_dim))
            .ok_or(AttentionError::SizeOverflow)?;
        let key_elements = shape
            .batch
            .checked_mul(shape.heads)
            .and_then(|value| value.checked_mul(shape.key_len))
            .and_then(|value| value.checked_mul(shape.head_dim))
            .ok_or(AttentionError::SizeOverflow)?;
        for (name, actual, expected) in [
            ("query", self.query.len(), query_elements),
            ("key", self.key.len(), key_elements),
            ("value", self.value.len(), key_elements),
            ("query_lengths", self.query_lengths.len(), shape.batch),
            ("key_lengths", self.key_lengths.len(), shape.batch),
        ] {
            if actual != expected {
                return Err(AttentionError::BufferLength {
                    name,
                    expected,
                    actual,
                });
            }
        }
        for (name, lengths, maximum) in [
            ("query_lengths", self.query_lengths, shape.query_len),
            ("key_lengths", self.key_lengths, shape.key_len),
        ] {
            for (batch, &length) in lengths.iter().enumerate() {
                if length > maximum {
                    return Err(AttentionError::SequenceLength {
                        name,
                        batch,
                        length,
                        maximum,
                    });
                }
            }
        }
        Ok(query_elements)
    }
}

pub fn tiled_attention(
    input: AttentionInput<'_>,
    config: KernelConfig,
) -> Result<TiledOutput, AttentionError> {
    let output_len = input.validate()?;
    if config.query_tile_size == 0 {
        return Err(AttentionError::ZeroTileSize("query_tile_size"));
    }
    if config.key_tile_size == 0 {
        return Err(AttentionError::ZeroTileSize("key_tile_size"));
    }
    let query_tile_size = config.query_tile_size.min(input.shape.query_len.max(1));
    let key_tile_size = config.key_tile_size.min(input.shape.key_len.max(1));
    let score_bytes = query_tile_size
        .checked_mul(key_tile_size)
        .and_then(|elements| elements.checked_mul(std::mem::size_of::<f64>()))
        .ok_or(AttentionError::SizeOverflow)?;
    let accumulator_bytes = query_tile_size
        .checked_mul(input.shape.head_dim)
        .and_then(|elements| elements.checked_mul(std::mem::size_of::<f64>()))
        .ok_or(AttentionError::SizeOverflow)?;
    let row_state_bytes = query_tile_size
        .checked_mul(std::mem::size_of::<f64>())
        .ok_or(AttentionError::SizeOverflow)?;
    if [score_bytes, accumulator_bytes, row_state_bytes]
        .into_iter()
        .any(|bytes| bytes > isize::MAX as usize)
    {
        return Err(AttentionError::SizeOverflow);
    }

    let mut values = vec![0.0_f32; output_len];
    let scratch_high_water_bytes =
        measure_scratch_allocations(|| run_tiled_kernel(input, config, &mut values));
    Ok(TiledOutput {
        values,
        scratch_high_water_bytes,
    })
}

fn run_tiled_kernel(input: AttentionInput<'_>, config: KernelConfig, output: &mut [f32]) {
    let AttentionShape {
        batch,
        heads,
        query_len,
        key_len,
        head_dim,
    } = input.shape;

    let query_tile = config.query_tile_size.min(query_len.max(1));
    let key_tile = config.key_tile_size.min(key_len.max(1));
    let mut scores = vec![f64::NEG_INFINITY; query_tile * key_tile];
    let mut maxima = vec![f64::NEG_INFINITY; query_tile];
    let mut sums = vec![0.0_f64; query_tile];
    let mut accumulators = vec![0.0_f64; query_tile * head_dim];
    let scale = 1.0_f64 / (head_dim as f64).sqrt();

    for batch_index in 0..batch {
        let valid_queries = input.query_lengths[batch_index];
        let valid_keys = input.key_lengths[batch_index];
        for head in 0..heads {
            let query_base = (batch_index * heads + head) * query_len * head_dim;
            let key_base = (batch_index * heads + head) * key_len * head_dim;
            let output_base = query_base;
            for query_start in (0..valid_queries).step_by(query_tile) {
                let query_count = (valid_queries - query_start).min(query_tile);
                maxima[..query_count].fill(f64::NEG_INFINITY);
                sums[..query_count].fill(0.0);
                accumulators[..query_count * head_dim].fill(0.0);

                for key_start in (0..valid_keys).step_by(key_tile) {
                    let key_count = (valid_keys - key_start).min(key_tile);
                    for local_query in 0..query_count {
                        let query_position = query_start + local_query;
                        let mut tile_maximum = f64::NEG_INFINITY;
                        for local_key in 0..key_count {
                            let key_position = key_start + local_key;
                            let visible = !input.causal || key_position <= query_position;
                            let score_index = local_query * key_tile + local_key;
                            if visible {
                                let mut dot = 0.0_f64;
                                for depth in 0..head_dim {
                                    dot += f64::from(
                                        input.query[query_base + query_position * head_dim + depth],
                                    ) * f64::from(
                                        input.key[key_base + key_position * head_dim + depth],
                                    );
                                }
                                let score = dot * scale;
                                scores[score_index] = score;
                                tile_maximum = tile_maximum.max(score);
                            } else {
                                scores[score_index] = f64::NEG_INFINITY;
                            }
                        }

                        if tile_maximum == f64::NEG_INFINITY {
                            continue;
                        }
                        let old_maximum = maxima[local_query];
                        let new_maximum = old_maximum.max(tile_maximum);
                        let old_scale = if sums[local_query] == 0.0 {
                            0.0
                        } else {
                            (old_maximum - new_maximum).exp()
                        };
                        let mut tile_sum = 0.0_f64;
                        for local_key in 0..key_count {
                            let score = scores[local_query * key_tile + local_key];
                            if score.is_finite() {
                                tile_sum += (score - new_maximum).exp();
                            }
                        }
                        let acc_base = local_query * head_dim;
                        for depth in 0..head_dim {
                            accumulators[acc_base + depth] *= old_scale;
                        }
                        for local_key in 0..key_count {
                            let score = scores[local_query * key_tile + local_key];
                            if score.is_finite() {
                                let weight = (score - new_maximum).exp();
                                let value_base = key_base + (key_start + local_key) * head_dim;
                                for depth in 0..head_dim {
                                    accumulators[acc_base + depth] +=
                                        weight * f64::from(input.value[value_base + depth]);
                                }
                            }
                        }
                        sums[local_query] = sums[local_query] * old_scale + tile_sum;
                        maxima[local_query] = new_maximum;
                    }
                }

                for (local_query, &denominator) in sums.iter().take(query_count).enumerate() {
                    if denominator > 0.0 {
                        let destination = output_base + (query_start + local_query) * head_dim;
                        let source = local_query * head_dim;
                        for depth in 0..head_dim {
                            output[destination + depth] =
                                (accumulators[source + depth] / denominator) as f32;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{dense_attention, tiled_attention, AttentionInput, AttentionShape, KernelConfig};

    #[test]
    fn tiled_kernel_matches_dense_oracle_for_batched_causal_inputs() {
        let shape = AttentionShape {
            batch: 2,
            heads: 2,
            query_len: 4,
            key_len: 5,
            head_dim: 3,
        };
        let query: Vec<f32> = (0..2 * 2 * 4 * 3)
            .map(|index| (index as f32 * 0.17).sin())
            .collect();
        let key: Vec<f32> = (0..2 * 2 * 5 * 3)
            .map(|index| (index as f32 * 0.11).cos())
            .collect();
        let value: Vec<f32> = (0..2 * 2 * 5 * 3)
            .map(|index| (index as f32 - 7.0) * 0.03)
            .collect();
        let query_lengths = [4, 3];
        let key_lengths = [5, 4];
        let input = AttentionInput {
            shape,
            query: &query,
            key: &key,
            value: &value,
            query_lengths: &query_lengths,
            key_lengths: &key_lengths,
            causal: true,
        };

        let expected = dense_attention(input).unwrap();
        let actual = tiled_attention(
            input,
            KernelConfig {
                query_tile_size: 3,
                key_tile_size: 2,
            },
        )
        .unwrap();

        for (actual, expected) in actual.values.iter().zip(expected) {
            assert!((f64::from(*actual) - expected).abs() <= 2.0e-6);
        }
        let first_invalid_query =
            (shape.heads * shape.query_len + query_lengths[1]) * shape.head_dim;
        assert_eq!(
            &actual.values[first_invalid_query..first_invalid_query + shape.head_dim],
            [0.0; 3]
        );
    }

    #[test]
    fn empty_key_sequences_produce_zero_rows_and_tile_bounded_scratch() {
        let shape = AttentionShape {
            batch: 1,
            heads: 1,
            query_len: 128,
            key_len: 128,
            head_dim: 8,
        };
        let query = vec![0.5; shape.query_len * shape.head_dim];
        let key = vec![1.0; shape.key_len * shape.head_dim];
        let value = vec![1.0; shape.key_len * shape.head_dim];
        let query_lengths = [shape.query_len];
        let key_lengths = [0];
        let result = tiled_attention(
            AttentionInput {
                shape,
                query: &query,
                key: &key,
                value: &value,
                query_lengths: &query_lengths,
                key_lengths: &key_lengths,
                causal: false,
            },
            KernelConfig {
                query_tile_size: 4,
                key_tile_size: 7,
            },
        )
        .unwrap();

        assert!(result.values.iter().all(|value| *value == 0.0));
        let tile_workspace_bound =
            (4 * 7 + 4 + 4 + 4 * shape.head_dim) * std::mem::size_of::<f64>();
        assert!(result.scratch_high_water_bytes <= tile_workspace_bound);
        assert!(
            result.scratch_high_water_bytes
                < shape.query_len * shape.key_len * std::mem::size_of::<f64>()
        );
    }

    #[test]
    fn finite_inputs_with_huge_logits_remain_stable() {
        let shape = AttentionShape {
            batch: 1,
            heads: 1,
            query_len: 1,
            key_len: 2,
            head_dim: 1,
        };
        let query = [1.0e20_f32];
        let key = [1.0e20_f32, -1.0e20_f32];
        let value = [2.0_f32, 8.0_f32];
        let sequence_lengths = [1];
        let input = AttentionInput {
            shape,
            query: &query,
            key: &key,
            value: &value,
            query_lengths: &sequence_lengths,
            key_lengths: &[2],
            causal: false,
        };

        let expected = dense_attention(input).unwrap();
        let actual = tiled_attention(
            input,
            KernelConfig {
                query_tile_size: 1,
                key_tile_size: 1,
            },
        )
        .unwrap();

        assert_eq!(actual.values, [2.0]);
        assert_eq!(expected, [2.0]);
    }
}
