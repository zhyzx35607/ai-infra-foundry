//! Typed inputs and cost estimates for complete speculative-decoding trees.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Workload characteristics and upper bounds used during configuration search.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Workload {
    /// Maximum number of drafted-token levels to consider.
    pub max_depth: u32,
    /// Maximum number of draft children per node to consider.
    pub max_branching: u32,
    /// Probability that one draft token matches the target token.
    pub draft_accuracy: f64,
    /// Number of resident prompt and generated-context tokens.
    pub context_tokens: u64,
    /// KV-cache storage in bytes for one token across all model layers.
    pub kv_bytes_per_token: u64,
}

impl Workload {
    /// Validate parameters shared by all candidate trees.
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.max_depth == 0 {
            return Err(ModelError::InvalidInput(
                "max_depth must be greater than zero".to_owned(),
            ));
        }
        if self.max_branching == 0 {
            return Err(ModelError::InvalidInput(
                "max_branching must be greater than zero".to_owned(),
            ));
        }
        if !self.draft_accuracy.is_finite() || !(0.0..=1.0).contains(&self.draft_accuracy) {
            return Err(ModelError::InvalidInput(
                "draft_accuracy must be finite and in [0, 1]".to_owned(),
            ));
        }
        if self.kv_bytes_per_token == 0 {
            return Err(ModelError::InvalidInput(
                "kv_bytes_per_token must be greater than zero".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Throughput, bandwidth, launch, and available-memory properties of the device.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct HardwareCosts {
    /// Maximum bytes available for the context and speculative-tree KV cache.
    pub memory_limit_bytes: u64,
    /// Draft-model tokens processed per second.
    pub draft_tokens_per_second: f64,
    /// Verifier tokens processed per second.
    pub verifier_tokens_per_second: f64,
    /// Effective memory bandwidth in bytes per second.
    pub memory_bandwidth_bytes_per_second: f64,
    /// Fixed draft-model launch and scheduling cost per tree level, in milliseconds.
    pub draft_launch_latency_ms: f64,
    /// Fixed verifier launch and scheduling cost in milliseconds.
    pub verifier_launch_latency_ms: f64,
}

impl HardwareCosts {
    /// Validate device values before calculating estimates.
    pub fn validate(&self) -> Result<(), ModelError> {
        validate_positive_finite(self.draft_tokens_per_second, "draft_tokens_per_second")?;
        validate_positive_finite(
            self.verifier_tokens_per_second,
            "verifier_tokens_per_second",
        )?;
        validate_positive_finite(
            self.memory_bandwidth_bytes_per_second,
            "memory_bandwidth_bytes_per_second",
        )?;
        validate_nonnegative_finite(self.draft_launch_latency_ms, "draft_launch_latency_ms")?;
        validate_nonnegative_finite(
            self.verifier_launch_latency_ms,
            "verifier_launch_latency_ms",
        )?;
        Ok(())
    }
}

/// Shape of one complete b-ary draft tree.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Hash, Serialize)]
pub struct TreeConfig {
    pub depth: u32,
    pub branching: u32,
}

/// Latency components for one draft-and-verify cycle, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct LatencyEstimate {
    pub draft_ms: f64,
    pub verifier_compute_ms: f64,
    pub verifier_memory_ms: f64,
    pub verifier_ms: f64,
    pub total_ms: f64,
}

/// Estimated work and resource use for one tree configuration.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct WorkEstimate {
    pub config: TreeConfig,
    /// Number of speculative nodes, excluding the root/context.
    pub node_count: u64,
    /// Expected number of accepted draft tokens per verification cycle.
    pub expected_accepted_tokens: f64,
    /// KV allocation for context plus every speculative node.
    pub kv_memory_bytes: u64,
    /// Estimated verifier KV reads across all tree nodes.
    pub verifier_read_bytes: u64,
    pub latency: LatencyEstimate,
}

impl WorkEstimate {
    /// Calculate work for a candidate tree using checked integer accounting.
    ///
    /// At each level, the verifier can choose any matching child of the accepted
    /// parent. Under independent per-child accuracy `p`, that level succeeds
    /// with probability `1 - (1 - p)^branching`. Verifier read traffic counts
    /// context KV plus the node's ancestor path for each node.
    pub fn calculate(
        workload: &Workload,
        hardware: &HardwareCosts,
        config: TreeConfig,
    ) -> Result<Self, ModelError> {
        workload.validate()?;
        hardware.validate()?;
        validate_config(workload, config)?;

        let (node_count, verifier_read_bytes) =
            tree_work(config, workload.context_tokens, workload.kv_bytes_per_token)?;
        let context_and_tree_tokens = workload.context_tokens.checked_add(node_count).ok_or(
            ModelError::ArithmeticOverflow("context and tree token count"),
        )?;
        let kv_memory_bytes = context_and_tree_tokens
            .checked_mul(workload.kv_bytes_per_token)
            .ok_or(ModelError::ArithmeticOverflow("KV memory bytes"))?;

        let per_level_acceptance =
            1.0 - (1.0 - workload.draft_accuracy).powf(config.branching as f64);
        let mut level_probability = per_level_acceptance;
        let mut expected_accepted_tokens = 0.0;
        for _ in 0..config.depth {
            expected_accepted_tokens += level_probability;
            level_probability *= per_level_acceptance;
        }
        if !expected_accepted_tokens.is_finite() {
            return Err(ModelError::NonFiniteEstimate("expected accepted tokens"));
        }

        let draft_ms = f64::from(config.depth) * hardware.draft_launch_latency_ms
            + (node_count as f64 / hardware.draft_tokens_per_second) * 1_000.0;
        let verifier_compute_ms =
            (node_count as f64 / hardware.verifier_tokens_per_second) * 1_000.0;
        let verifier_memory_ms =
            (verifier_read_bytes as f64 / hardware.memory_bandwidth_bytes_per_second) * 1_000.0;
        let verifier_ms =
            hardware.verifier_launch_latency_ms + verifier_compute_ms.max(verifier_memory_ms);
        let total_ms = draft_ms + verifier_ms;
        if !draft_ms.is_finite()
            || !verifier_compute_ms.is_finite()
            || !verifier_memory_ms.is_finite()
            || !verifier_ms.is_finite()
            || !total_ms.is_finite()
        {
            return Err(ModelError::NonFiniteEstimate("latency"));
        }

        Ok(Self {
            config,
            node_count,
            expected_accepted_tokens,
            kv_memory_bytes,
            verifier_read_bytes,
            latency: LatencyEstimate {
                draft_ms,
                verifier_compute_ms,
                verifier_memory_ms,
                verifier_ms,
                total_ms,
            },
        })
    }

    /// Whether this estimate fits the configured KV-memory budget.
    pub fn fits_memory(&self, hardware: &HardwareCosts) -> bool {
        self.kv_memory_bytes <= hardware.memory_limit_bytes
    }
}

/// Count all nodes and verifier KV reads in the complete tree.
pub fn tree_work(
    config: TreeConfig,
    context_tokens: u64,
    kv_bytes_per_token: u64,
) -> Result<(u64, u64), ModelError> {
    if config.depth == 0 || config.branching == 0 {
        return Err(ModelError::InvalidInput(
            "tree depth and branching must be greater than zero".to_owned(),
        ));
    }
    if kv_bytes_per_token == 0 {
        return Err(ModelError::InvalidInput(
            "kv_bytes_per_token must be greater than zero".to_owned(),
        ));
    }

    let mut level_nodes = 1_u64;
    let mut total_nodes = 0_u64;
    let mut total_read_tokens = 0_u64;
    for level in 1..=config.depth {
        level_nodes = level_nodes
            .checked_mul(u64::from(config.branching))
            .ok_or(ModelError::ArithmeticOverflow("tree nodes at level"))?;
        total_nodes = total_nodes
            .checked_add(level_nodes)
            .ok_or(ModelError::ArithmeticOverflow("total tree nodes"))?;
        let context_and_path =
            context_tokens
                .checked_add(u64::from(level))
                .ok_or(ModelError::ArithmeticOverflow(
                    "context and verifier path tokens",
                ))?;
        let level_read_tokens =
            level_nodes
                .checked_mul(context_and_path)
                .ok_or(ModelError::ArithmeticOverflow(
                    "verifier read tokens at level",
                ))?;
        total_read_tokens = total_read_tokens
            .checked_add(level_read_tokens)
            .ok_or(ModelError::ArithmeticOverflow("total verifier read tokens"))?;
    }
    let verifier_read_bytes = total_read_tokens
        .checked_mul(kv_bytes_per_token)
        .ok_or(ModelError::ArithmeticOverflow("verifier read bytes"))?;
    Ok((total_nodes, verifier_read_bytes))
}

/// Errors found while validating inputs or computing resource estimates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelError {
    InvalidInput(String),
    ConfigOutOfBounds,
    ArithmeticOverflow(&'static str),
    NonFiniteEstimate(&'static str),
}

impl fmt::Display for ModelError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(message) => formatter.write_str(message),
            Self::ConfigOutOfBounds => {
                formatter.write_str("tree config exceeds workload depth or branching bounds")
            }
            Self::ArithmeticOverflow(operation) => {
                write!(formatter, "integer overflow while calculating {operation}")
            }
            Self::NonFiniteEstimate(component) => {
                write!(formatter, "non-finite estimate for {component}")
            }
        }
    }
}

impl std::error::Error for ModelError {}

fn validate_config(workload: &Workload, config: TreeConfig) -> Result<(), ModelError> {
    if config.depth == 0
        || config.branching == 0
        || config.depth > workload.max_depth
        || config.branching > workload.max_branching
    {
        return Err(ModelError::ConfigOutOfBounds);
    }
    Ok(())
}

fn validate_positive_finite(value: f64, name: &'static str) -> Result<(), ModelError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(ModelError::InvalidInput(format!(
            "{name} must be finite and greater than zero"
        )));
    }
    Ok(())
}

fn validate_nonnegative_finite(value: f64, name: &'static str) -> Result<(), ModelError> {
    if !value.is_finite() || value < 0.0 {
        return Err(ModelError::InvalidInput(format!(
            "{name} must be finite and nonnegative"
        )));
    }
    Ok(())
}
