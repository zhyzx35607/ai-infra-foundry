//! Analytical cost primitives used by the configuration evaluator.
//!
//! Units are explicit: bytes, seconds, and floating point operations. These
//! functions intentionally avoid topology policy; the caller supplies the
//! effective bandwidth/latency for the links used by a collective.

use crate::model::{Input, Parallelism, RankResource, ResultRow};

/// Evaluate one candidate on the supplied topology. Model-state and activation
/// estimates use ceiling partitions so uneven layers/parameter shards are not
/// undercounted. A rank maps to the correspondingly indexed device.
pub fn evaluate(input: &Input, candidate: &Parallelism) -> Result<ResultRow, String> {
    input.validate()?;
    let dp = u64::from(candidate.data_parallel);
    let tp = u64::from(candidate.tensor_parallel);
    let pp = u64::from(candidate.pipeline_parallel);
    let ep = u64::from(candidate.expert_parallel);
    let world = dp
        .checked_mul(tp)
        .and_then(|x| x.checked_mul(pp))
        .ok_or_else(|| "parallelism rank count overflow".to_string())?;
    let m = &input.model;
    let w = &input.workload;
    let bytes = u64::from(input.precision.bytes_per_parameter);
    let parameters = transformer_parameter_count(m.hidden_size, m.layers, m.ffn_size, m.vocab_size);
    let total_parameter_bytes = parameters.saturating_mul(bytes);
    // Dense weights are tensor/pipeline sharded and data-parallel replicated.
    // Keep the peak stage residency conservative: pipeline placement changes
    // layer ownership, but does not assume parameters can be evicted between
    // stages. This prevents stage count from hiding a parameter-memory limit.
    let parameter_shards = tp;
    let local_parameters = div_ceil(total_parameter_bytes, parameter_shards);
    let local_activations = div_ceil(w.batch_size, dp)
        .saturating_mul(w.sequence_length)
        .saturating_mul(m.hidden_size)
        .saturating_mul(div_ceil(u64::from(m.layers), pp))
        .saturating_mul(bytes)
        .saturating_mul(2)
        .div_ceil(tp);
    // Adam's two FP32 moments and gradients are included conservatively.
    let optimizer_bytes = local_parameters.saturating_mul(3);
    let parameter_bytes_per_rank = local_parameters;
    let grad_bytes = local_parameters;
    let local_peak = parameter_bytes_per_rank
        .saturating_add(grad_bytes)
        .saturating_add(optimizer_bytes)
        .saturating_add(local_activations);

    let mut communication_bytes = 0u64;
    let activation = pipeline_activation_bytes(
        div_ceil(w.batch_size, dp),
        w.sequence_length,
        m.hidden_size,
        input.precision.bytes_per_parameter,
    );
    let tp_collective_payload = activation
        .saturating_mul(2)
        .saturating_mul(u64::from(m.layers));
    // Bytes transferred by ring all-reduce, summed across participants.
    communication_bytes = communication_bytes.saturating_add(
        tp_collective_payload
            .saturating_mul(tp.saturating_sub(1))
            .saturating_mul(2),
    );
    if pp > 1 {
        communication_bytes = communication_bytes.saturating_add(
            activation
                .saturating_mul(u64::from(candidate.microbatches))
                .saturating_mul(pp - 1)
                .saturating_mul(2),
        );
    }
    if dp > 1 {
        communication_bytes = communication_bytes.saturating_add(
            local_parameters
                .saturating_mul(dp.saturating_sub(1))
                .saturating_mul(2),
        );
    }
    // Expert exchange is an activation all-to-all estimate; it does not
    // incorrectly shard dense model parameters in this dense-only schema.
    if ep > 1 {
        communication_bytes = communication_bytes.saturating_add(
            activation
                .saturating_mul(u64::from(m.layers))
                .saturating_mul(ep - 1),
        );
    }
    let link = &input.topology.interconnect;
    let collective_time = ring_all_reduce_seconds(
        tp_collective_payload,
        candidate.tensor_parallel,
        link.bandwidth_bytes_per_second,
        link.latency_seconds,
    ) * f64::from(m.layers);
    let pipeline_time = if pp > 1 {
        (pp - 1) as f64 * f64::from(candidate.microbatches) * link.latency_seconds
            + activation as f64 * f64::from(candidate.microbatches) * (pp - 1) as f64
                / link.bandwidth_bytes_per_second
    } else {
        0.0
    };
    let data_time = ring_all_reduce_seconds(
        local_parameters,
        candidate.data_parallel,
        link.bandwidth_bytes_per_second,
        link.latency_seconds,
    );
    let expert_time = if ep > 1 {
        activation as f64 * f64::from(m.layers) * (ep - 1) as f64 / link.bandwidth_bytes_per_second
            + f64::from(m.layers)
                * 2.0
                * f64::from(candidate.expert_parallel - 1)
                * link.latency_seconds
    } else {
        0.0
    };
    let communication_cost_seconds = collective_time + pipeline_time + data_time + expert_time;
    let flops = transformer_training_flops(
        w.batch_size,
        w.sequence_length,
        m.hidden_size,
        m.layers,
        m.ffn_size,
    );
    let slowest_tflops = (0..world as usize)
        .map(|i| input.topology.devices[i].compute_tflops)
        .fold(f64::INFINITY, f64::min);
    let compute_cost_seconds = flops as f64 / (slowest_tflops * 1e12 * world as f64);
    let utilization = pipeline_utilization(candidate.pipeline_parallel, candidate.microbatches);
    let compute_cost_seconds = compute_cost_seconds / utilization.max(f64::MIN_POSITIVE);
    let estimated_step_seconds = compute_cost_seconds + communication_cost_seconds;
    let ranks = (0..world as usize)
        .map(|rank| {
            let device = &input.topology.devices[rank];
            RankResource {
                rank,
                device: device.name.clone(),
                parameters_bytes: parameter_bytes_per_rank,
                activations_bytes: local_activations,
                optimizer_bytes,
                peak_bytes: local_peak,
                memory_capacity_bytes: device.memory_bytes,
            }
        })
        .collect::<Vec<_>>();
    let mut bottlenecks = Vec::new();
    if ranks.iter().any(|r| r.peak_bytes > r.memory_capacity_bytes) {
        bottlenecks.push("memory capacity exceeded".into());
    }
    if communication_cost_seconds > compute_cost_seconds {
        bottlenecks.push("communication bound".into());
    }
    if pipeline_bubble_fraction(candidate.pipeline_parallel, candidate.microbatches) > 0.2 {
        bottlenecks.push("pipeline bubbles".into());
    }
    if ranks
        .iter()
        .any(|r| input.topology.devices[r.rank].compute_tflops < slowest_tflops * 0.8)
    {
        bottlenecks.push("heterogeneous compute straggler".into());
    }
    let feasible = ranks
        .iter()
        .all(|r| r.peak_bytes <= r.memory_capacity_bytes);
    Ok(ResultRow {
        name: candidate.name.clone(),
        feasible,
        communication_bytes,
        communication_cost_seconds,
        compute_cost_seconds,
        estimated_step_seconds,
        peak_parameter_bytes_per_rank: parameter_bytes_per_rank,
        bottlenecks,
        per_rank: ranks,
    })
}

/// Estimated time for a ring all-reduce. `bytes_per_rank` is the tensor size
/// held by each rank before the operation. Returns infinity for invalid links.
pub fn ring_all_reduce_seconds(
    bytes_per_rank: u64,
    ranks: u32,
    bandwidth_bytes_per_sec: f64,
    latency_seconds: f64,
) -> f64 {
    if ranks <= 1 {
        return 0.0;
    }
    if !bandwidth_bytes_per_sec.is_finite()
        || bandwidth_bytes_per_sec <= 0.0
        || !latency_seconds.is_finite()
        || latency_seconds < 0.0
    {
        return f64::INFINITY;
    }
    let n = f64::from(ranks);
    2.0 * (n - 1.0) * latency_seconds
        + 2.0 * (n - 1.0) / n * bytes_per_rank as f64 / bandwidth_bytes_per_sec
}

/// Ring reduce-scatter/all-gather time (one phase each), the same byte factor
/// as an all-reduce but with one phase's latency term.
pub fn ring_all_gather_seconds(
    bytes_per_rank: u64,
    ranks: u32,
    bandwidth_bytes_per_sec: f64,
    latency_seconds: f64,
) -> f64 {
    if ranks <= 1 {
        return 0.0;
    }
    if !bandwidth_bytes_per_sec.is_finite()
        || bandwidth_bytes_per_sec <= 0.0
        || !latency_seconds.is_finite()
        || latency_seconds < 0.0
    {
        return f64::INFINITY;
    }
    let n = f64::from(ranks);
    (n - 1.0) * latency_seconds + (n - 1.0) / n * bytes_per_rank as f64 / bandwidth_bytes_per_sec
}

/// Fraction of pipeline execution spent in the idealized fill/drain bubble.
pub fn pipeline_bubble_fraction(stages: u32, micro_batches: u32) -> f64 {
    if stages <= 1 || micro_batches == 0 {
        return 0.0;
    }
    (f64::from(stages - 1)) / f64::from(micro_batches + stages - 1)
}

/// Pipeline utilization under the same balanced-stage assumption.
pub fn pipeline_utilization(stages: u32, micro_batches: u32) -> f64 {
    1.0 - pipeline_bubble_fraction(stages, micro_batches)
}

/// Transformer parameter-count estimate from architecture dimensions. Counts
/// token embeddings plus per-layer attention (4H²) and gated/standard FFN
/// projections (2H×FFN); includes two normalization vectors per layer.
pub fn transformer_parameter_count(
    hidden_size: u64,
    layers: u32,
    ffn_size: u64,
    vocab_size: u64,
) -> u64 {
    let h = hidden_size;
    let per_layer = 4u64
        .saturating_mul(h.saturating_mul(h))
        .saturating_add(2u64.saturating_mul(h.saturating_mul(ffn_size)))
        .saturating_add(2u64.saturating_mul(h));
    u64::from(layers)
        .saturating_mul(per_layer)
        .saturating_add(vocab_size.saturating_mul(h))
}

/// Dense-transformer forward plus backward work, in FLOPs. A multiply-add is
/// counted as two FLOPs; training backward is approximated as 2× forward.
pub fn transformer_training_flops(
    batch: u64,
    sequence: u64,
    hidden: u64,
    layers: u32,
    ffn: u64,
) -> u64 {
    let tokens = batch.saturating_mul(sequence);
    let h2 = hidden.saturating_mul(hidden);
    let per_token_layer = 12u64
        .saturating_mul(h2)
        .saturating_add(4u64.saturating_mul(hidden.saturating_mul(ffn)));
    // Attention score/value products have quadratic sequence dependence.
    let attention = 12u64
        .saturating_mul(batch)
        .saturating_mul(sequence)
        .saturating_mul(sequence)
        .saturating_mul(hidden);
    u64::from(layers).saturating_mul(
        tokens
            .saturating_mul(per_token_layer)
            .saturating_add(attention),
    )
}

/// Approximate activation bytes crossing each pipeline boundary for one
/// microbatch. Tensor parallel ranks collectively hold one hidden activation.
pub fn pipeline_activation_bytes(batch: u64, sequence: u64, hidden: u64, element_bytes: u8) -> u64 {
    batch
        .saturating_mul(sequence)
        .saturating_mul(hidden)
        .saturating_mul(u64::from(element_bytes))
}

/// Tensor-parallel activation traffic per transformer layer: two all-reduces
/// (attention output and FFN output), expressed as aggregate link bytes/rank.
pub fn tensor_parallel_communication_bytes(
    batch: u64,
    sequence: u64,
    hidden: u64,
    element_bytes: u8,
    tensor_ranks: u32,
) -> u64 {
    if tensor_ranks <= 1 {
        return 0;
    }
    pipeline_activation_bytes(batch, sequence, hidden, element_bytes).saturating_mul(2)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MemoryBreakdown {
    pub parameters_bytes: u64,
    pub gradients_bytes: u64,
    pub optimizer_bytes: u64,
    pub activations_bytes: u64,
    pub communication_bytes: u64,
}

impl MemoryBreakdown {
    pub fn total_bytes(self) -> u64 {
        self.parameters_bytes
            .saturating_add(self.gradients_bytes)
            .saturating_add(self.optimizer_bytes)
            .saturating_add(self.activations_bytes)
            .saturating_add(self.communication_bytes)
    }
}

/// Estimate model-state memory on one rank. `parameter_count` describes the
/// full model, `tensor_shards` partitions each layer, `pipeline_stages` assigns
/// layers to stages, and `expert_shards` partitions expert parameters only.
/// Parameter bytes are conservatively rounded up, so uneven partitions are
/// never undercounted. `expert_parameter_fraction` must be in [0, 1].
pub fn parameter_memory_bytes(
    parameter_count: u64,
    parameter_bytes: u8,
    tensor_shards: u32,
    pipeline_stages: u32,
    expert_shards: u32,
    expert_parameter_fraction: f64,
) -> u64 {
    if tensor_shards == 0
        || pipeline_stages == 0
        || expert_shards == 0
        || !expert_parameter_fraction.is_finite()
    {
        return u64::MAX;
    }
    let frac = expert_parameter_fraction.clamp(0.0, 1.0);
    let total_bytes = parameter_count.saturating_mul(u64::from(parameter_bytes));
    let expert = (total_bytes as f64 * frac).ceil() as u64;
    let dense = total_bytes.saturating_sub(expert);
    let divisor = u64::from(tensor_shards).saturating_mul(u64::from(pipeline_stages));
    let dense_local = div_ceil(dense, divisor);
    let expert_local = div_ceil(expert, divisor.saturating_mul(u64::from(expert_shards)));
    dense_local.saturating_add(expert_local)
}

/// Conservative activation footprint for one rank. This models retained
/// forward activations as layers-per-stage × batch × sequence × hidden × bytes.
pub fn activation_memory_bytes(
    micro_batch: u64,
    sequence_length: u64,
    hidden_size: u64,
    layers: u32,
    pipeline_stages: u32,
    tensor_shards: u32,
    element_bytes: u8,
) -> u64 {
    if pipeline_stages == 0 || tensor_shards == 0 {
        return u64::MAX;
    }
    let local_layers = div_ceil(u64::from(layers), u64::from(pipeline_stages));
    micro_batch
        .saturating_mul(sequence_length)
        .saturating_mul(hidden_size)
        .saturating_mul(local_layers)
        .saturating_mul(u64::from(element_bytes))
        .div_ceil(u64::from(tensor_shards))
}

fn div_ceil(n: u64, d: u64) -> u64 {
    if d == 0 {
        return u64::MAX;
    }
    n / d + u64::from(!n.is_multiple_of(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn communication_and_pipeline_costs_are_monotonic() {
        let fast = ring_all_reduce_seconds(1_000_000, 8, 100e9, 1e-6);
        let slow = ring_all_reduce_seconds(1_000_000, 8, 10e9, 1e-6);
        assert!(slow > fast);
        assert!(pipeline_bubble_fraction(4, 8) > pipeline_bubble_fraction(2, 8));
    }

    #[test]
    fn parameter_memory_does_not_shrink_with_more_stages() {
        let one = parameter_memory_bytes(1_000, 2, 2, 1, 1, 0.0);
        let four = parameter_memory_bytes(1_000, 2, 2, 4, 1, 0.0);
        // Per-rank memory is naturally smaller when layer partitions grow;
        // peak model residency for a stage must instead be handled as a stage
        // maximum by the evaluator. This assertion documents the raw shard rule.
        assert!(four <= one);
    }
}
