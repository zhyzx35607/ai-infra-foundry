use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Model {
    pub layers: u64,
    pub kv_heads: u64,
    pub head_dim: u64,
    pub dtype_bytes: u64,
}

impl Model {
    /// Validates dimensions and ensures the per-token footprint is representable.
    ///
    /// # Errors
    /// Returns an error when dimensions are zero or arithmetic overflows.
    pub fn validate(&self) -> Result<(), SchemaError> {
        self.bytes_per_token().map(|_| ())
    }

    /// Returns the total KV bytes occupied by one token across all layers.
    ///
    /// # Errors
    /// Returns an error when dimensions are zero or arithmetic overflows.
    pub fn bytes_per_token(&self) -> Result<u64, SchemaError> {
        if self.layers == 0 || self.kv_heads == 0 || self.head_dim == 0 || self.dtype_bytes == 0 {
            return Err(SchemaError::Invalid(
                "model dimensions and dtype_bytes must be nonzero",
            ));
        }
        self.layers
            .checked_mul(self.kv_heads)
            .and_then(|value| value.checked_mul(self.head_dim))
            .and_then(|value| value.checked_mul(self.dtype_bytes))
            .and_then(|value| value.checked_mul(2))
            .ok_or(SchemaError::Overflow)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct SequenceLengths {
    pub distribution: Distribution,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Distribution {
    Fixed {
        value: u64,
    },
    Uniform {
        min: u64,
        max: u64,
    },
    Normal {
        mean: f64,
        stddev: f64,
        min: u64,
        max: u64,
    },
}

impl Distribution {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    fn validate(&self, allow_zero: bool) -> Result<(), SchemaError> {
        let min_allowed = u64::from(!allow_zero);
        match *self {
            Self::Fixed { value } if value < min_allowed => Err(SchemaError::Invalid(
                "fixed sequence length is below minimum",
            )),
            Self::Uniform { min, max } if min < min_allowed || min > max => {
                Err(SchemaError::Invalid("uniform sequence bounds are invalid"))
            }
            Self::Normal {
                mean,
                stddev,
                min,
                max,
            } if !mean.is_finite()
                || !stddev.is_finite()
                || stddev < 0.0
                || min < min_allowed
                || min > max =>
            {
                Err(SchemaError::Invalid(
                    "normal sequence parameters are invalid",
                ))
            }
            Self::Fixed { .. } | Self::Uniform { .. } | Self::Normal { .. } => Ok(()),
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    fn sample(&self, rng: &mut SplitMix64) -> u64 {
        match *self {
            Self::Fixed { value } => value,
            Self::Uniform { min, max } => {
                let range = max - min;
                if range == u64::MAX {
                    rng.next_u64()
                } else {
                    min + rng.below(range + 1)
                }
            }
            Self::Normal {
                mean,
                stddev,
                min,
                max,
            } => (mean + stddev * rng.standard_normal())
                .round()
                .clamp(min as f64, max as f64) as u64,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Arrival {
    Fixed { interval_ms: u64 },
    Poisson { rate_per_second: f64 },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Workload {
    pub seed: u64,
    pub requests: u64,
    pub duration_ms: u64,
    pub arrival: Arrival,
    pub prompt: SequenceLengths,
    pub generation: SequenceLengths,
}

impl Workload {
    /// Validates request bounds, arrival parameters, and sequence distributions.
    ///
    /// # Errors
    /// Returns an error when any workload parameter is invalid.
    pub fn validate(&self) -> Result<(), SchemaError> {
        if self.requests > 1_000_000 {
            return Err(SchemaError::Invalid(
                "request count exceeds hard limit of 1000000",
            ));
        }
        match self.arrival {
            Arrival::Fixed { interval_ms: 0 } => {
                return Err(SchemaError::Invalid(
                    "fixed arrival interval must be positive",
                ))
            }
            Arrival::Poisson { rate_per_second }
                if !rate_per_second.is_finite() || rate_per_second <= 0.0 =>
            {
                return Err(SchemaError::Invalid(
                    "Poisson rate must be finite and positive",
                ));
            }
            _ => {}
        }
        self.prompt.distribution.validate(false)?;
        self.generation.distribution.validate(true)?;
        Ok(())
    }

    /// Generates all request identities and samples deterministically from `seed`.
    ///
    /// Requests beyond `duration_ms` are omitted.
    ///
    /// # Errors
    /// Returns an error when the schema is invalid or generated time overflows.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss
    )]
    pub fn sample_requests(&self) -> Result<Vec<Request>, SchemaError> {
        self.validate()?;
        let capacity = usize::try_from(self.requests)
            .map_err(|_| SchemaError::Invalid("request count cannot fit in memory"))?;
        let mut rng = SplitMix64::new(self.seed);
        let mut requests = Vec::with_capacity(capacity);
        let mut elapsed_ms = 0.0_f64;
        for index in 0..self.requests {
            let interval = match self.arrival {
                Arrival::Fixed { interval_ms } => interval_ms as f64,
                Arrival::Poisson { rate_per_second } => {
                    -rng.uniform_open().ln() * 1_000.0 / rate_per_second
                }
            };
            elapsed_ms += interval;
            let arrival_ms = elapsed_ms.round();
            if !arrival_ms.is_finite() || arrival_ms > u64::MAX as f64 {
                return Err(SchemaError::Overflow);
            }
            let request = Request {
                id: format!("req-{index:016x}"),
                arrival_ms: arrival_ms as u64,
                prompt_tokens: self.prompt.distribution.sample(&mut rng),
                generation_tokens: self.generation.distribution.sample(&mut rng),
            };
            if request.arrival_ms > self.duration_ms {
                break;
            }
            requests.push(request);
        }
        Ok(requests)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Request {
    pub id: String,
    pub arrival_ms: u64,
    pub prompt_tokens: u64,
    pub generation_tokens: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaError {
    Invalid(&'static str),
    Overflow,
}

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => write!(f, "invalid schema: {message}"),
            Self::Overflow => f.write_str("schema arithmetic overflow"),
        }
    }
}

impl std::error::Error for SchemaError {}

struct SplitMix64 {
    state: u64,
    spare_normal: Option<f64>,
}

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self {
            state: seed,
            spare_normal: None,
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    #[allow(clippy::cast_precision_loss)]
    fn uniform_open(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64 + 0.5) / 9_007_199_254_740_992.0
    }

    fn below(&mut self, bound: u64) -> u64 {
        let threshold = bound.wrapping_neg() % bound;
        loop {
            let value = self.next_u64();
            if value >= threshold {
                return value % bound;
            }
        }
    }

    fn standard_normal(&mut self) -> f64 {
        if let Some(spare) = self.spare_normal.take() {
            return spare;
        }
        let radius = (-2.0 * self.uniform_open().ln()).sqrt();
        let angle = std::f64::consts::TAU * self.uniform_open();
        self.spare_normal = Some(radius * angle.sin());
        radius * angle.cos()
    }
}
