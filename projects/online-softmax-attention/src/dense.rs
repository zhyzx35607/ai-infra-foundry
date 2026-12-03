use crate::{AttentionError, AttentionInput};

/// Computes a dense f64 oracle for the f32 inputs.
///
/// This deliberately materializes each head's complete query-by-key score
/// matrix. The tiled implementation uses a separate online recurrence and
/// never calls this function.
pub fn dense_attention(input: AttentionInput<'_>) -> Result<Vec<f64>, AttentionError> {
    let output_len = input.validate()?;
    let shape = input.shape;
    let score_count = shape
        .query_len
        .checked_mul(shape.key_len)
        .ok_or(AttentionError::SizeOverflow)?;
    let score_bytes = score_count
        .checked_mul(std::mem::size_of::<f64>())
        .ok_or(AttentionError::SizeOverflow)?;
    let output_bytes = output_len
        .checked_mul(std::mem::size_of::<f64>())
        .ok_or(AttentionError::SizeOverflow)?;
    if score_bytes > isize::MAX as usize || output_bytes > isize::MAX as usize {
        return Err(AttentionError::SizeOverflow);
    }
    let mut output = vec![0.0_f64; output_len];
    let mut scores = vec![f64::NEG_INFINITY; score_count];
    let scale = 1.0_f64 / (shape.head_dim as f64).sqrt();

    for batch in 0..shape.batch {
        let valid_queries = input.query_lengths[batch];
        let valid_keys = input.key_lengths[batch];
        for head in 0..shape.heads {
            scores.fill(f64::NEG_INFINITY);
            let tensor_base = (batch * shape.heads + head) * shape.query_len * shape.head_dim;
            let key_base = (batch * shape.heads + head) * shape.key_len * shape.head_dim;

            for query_position in 0..valid_queries {
                let query_offset = tensor_base + query_position * shape.head_dim;
                for key_position in 0..valid_keys {
                    if input.causal && key_position > query_position {
                        continue;
                    }

                    let key_offset = key_base + key_position * shape.head_dim;
                    let mut dot = 0.0_f64;
                    for depth in 0..shape.head_dim {
                        dot += f64::from(input.query[query_offset + depth])
                            * f64::from(input.key[key_offset + depth]);
                    }
                    scores[query_position * shape.key_len + key_position] = dot * scale;
                }
            }

            for query_position in 0..valid_queries {
                let row =
                    &scores[query_position * shape.key_len..(query_position + 1) * shape.key_len];
                let maximum = row.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                if maximum == f64::NEG_INFINITY {
                    continue;
                }

                let positive_infinities =
                    row.iter().filter(|&&score| score == f64::INFINITY).count();
                let normalizer = if positive_infinities == 0 {
                    row.iter()
                        .filter(|&&score| score != f64::NEG_INFINITY)
                        .map(|&score| (score - maximum).exp())
                        .sum::<f64>()
                } else {
                    positive_infinities as f64
                };
                let output_offset = tensor_base + query_position * shape.head_dim;
                for key_position in 0..valid_keys {
                    let score = scores[query_position * shape.key_len + key_position];
                    let probability = if positive_infinities > 0 {
                        if score == f64::INFINITY {
                            1.0 / normalizer
                        } else {
                            0.0
                        }
                    } else if score == f64::NEG_INFINITY {
                        0.0
                    } else {
                        (score - maximum).exp() / normalizer
                    };
                    let value_offset = key_base + key_position * shape.head_dim;
                    for depth in 0..shape.head_dim {
                        output[output_offset + depth] +=
                            probability * f64::from(input.value[value_offset + depth]);
                    }
                }
            }
        }
    }

    Ok(output)
}
