//! Explicit, reproducible compatibility checks for inference requests.

/// Sampling settings are represented in integer units so equality is stable
/// across platforms and JSON replay does not depend on floating-point parsing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodeParams {
    /// Temperature in millionths, for example `1_000_000` means `1.0`.
    pub temperature_micros: u32,
    /// Top-p in millionths, for example `900_000` means `0.9`.
    pub top_p_micros: u32,
    pub top_k: u32,
    pub seed: Option<u64>,
    /// Repetition penalty in millionths, where `1_000_000` means `1.0`.
    pub repetition_penalty_micros: u32,
}

/// All request properties relevant to safe coalescing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InferenceRequest {
    pub id: String,
    pub model_version: String,
    pub adapter_id: Option<String>,
    pub prompt_tokens: Vec<u32>,
    pub decode: DecodeParams,
}

/// Replay input representation using human-readable floating point sampling settings.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct ReplayRequest {
    pub id: String,
    pub model: String,
    pub adapter: Option<String>,
    pub tokens: Vec<u32>,
    pub decoding: ReplayDecodeParams,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct ReplayDecodeParams {
    pub temperature: f64,
    pub top_p: f64,
    pub top_k: u32,
    pub seed: Option<u64>,
    #[serde(default = "default_penalty")]
    pub repetition_penalty: f64,
}

fn default_penalty() -> f64 {
    1.0
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
impl From<ReplayRequest> for InferenceRequest {
    fn from(value: ReplayRequest) -> Self {
        Self {
            id: value.id,
            model_version: value.model,
            adapter_id: value.adapter,
            prompt_tokens: value.tokens,
            decode: DecodeParams {
                temperature_micros: (value.decoding.temperature * 1_000_000.0).round() as u32,
                top_p_micros: (value.decoding.top_p * 1_000_000.0).round() as u32,
                top_k: value.decoding.top_k,
                seed: value.decoding.seed,
                repetition_penalty_micros: (value.decoding.repetition_penalty * 1_000_000.0).round()
                    as u32,
            },
        }
    }
}

/// Why two otherwise eligible requests cannot share a prefill batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompatibilityReason {
    ModelVersionMismatch,
    AdapterMismatch,
    DecodingParametersMismatch,
    PrefixTooShort {
        common_tokens: usize,
        required_tokens: usize,
    },
}

/// Details of a compatible pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Compatibility {
    pub common_prefix_tokens: usize,
}

/// Returns the common token-prefix length if identity, sampling settings, and
/// the minimum reusable prefix all match. The ordering of checks is stable,
/// making the reported rejection reason deterministic.
///
/// # Errors
/// Returns the first incompatible identity, decoding, or prefix constraint.
pub fn compatibility(
    left: &InferenceRequest,
    right: &InferenceRequest,
    minimum_prefix_tokens: usize,
) -> Result<Compatibility, CompatibilityReason> {
    if left.model_version != right.model_version {
        return Err(CompatibilityReason::ModelVersionMismatch);
    }
    if left.adapter_id != right.adapter_id {
        return Err(CompatibilityReason::AdapterMismatch);
    }
    if left.decode != right.decode {
        return Err(CompatibilityReason::DecodingParametersMismatch);
    }

    let common_prefix_tokens = left
        .prompt_tokens
        .iter()
        .zip(&right.prompt_tokens)
        .take_while(|(a, b)| a == b)
        .count();
    if common_prefix_tokens < minimum_prefix_tokens {
        return Err(CompatibilityReason::PrefixTooShort {
            common_tokens: common_prefix_tokens,
            required_tokens: minimum_prefix_tokens,
        });
    }
    Ok(Compatibility {
        common_prefix_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: &str) -> InferenceRequest {
        InferenceRequest {
            id: id.into(),
            model_version: "model@v1".into(),
            adapter_id: Some("adapter-a".into()),
            prompt_tokens: vec![11, 12, 13, 14],
            decode: DecodeParams {
                temperature_micros: 700_000,
                top_p_micros: 900_000,
                top_k: 40,
                seed: Some(7),
                repetition_penalty_micros: 1_000_000,
            },
        }
    }

    #[test]
    fn accepts_matching_identity_and_reports_exact_reuse() {
        let left = request("a");
        let mut right = request("b");
        right.prompt_tokens[3] = 99;
        assert_eq!(
            compatibility(&left, &right, 3),
            Ok(Compatibility {
                common_prefix_tokens: 3
            })
        );
    }

    #[test]
    fn rejects_model_adapter_sampling_and_short_prefix_in_order() {
        let base = request("a");
        let mut other = request("b");
        other.model_version = "model@v2".into();
        assert_eq!(
            compatibility(&base, &other, 1),
            Err(CompatibilityReason::ModelVersionMismatch)
        );

        other = request("b");
        other.adapter_id = Some("adapter-b".into());
        assert_eq!(
            compatibility(&base, &other, 1),
            Err(CompatibilityReason::AdapterMismatch)
        );

        other = request("b");
        other.decode.seed = Some(8);
        assert_eq!(
            compatibility(&base, &other, 1),
            Err(CompatibilityReason::DecodingParametersMismatch)
        );

        other = request("b");
        other.prompt_tokens[1] = 99;
        assert_eq!(
            compatibility(&base, &other, 2),
            Err(CompatibilityReason::PrefixTooShort {
                common_tokens: 1,
                required_tokens: 2
            })
        );
    }

    #[test]
    fn empty_prompts_do_not_claim_a_nonempty_reusable_prefix() {
        let mut left = request("a");
        let mut right = request("b");
        left.prompt_tokens.clear();
        right.prompt_tokens.clear();
        assert_eq!(
            compatibility(&left, &right, 1),
            Err(CompatibilityReason::PrefixTooShort {
                common_tokens: 0,
                required_tokens: 1
            })
        );
    }
}
