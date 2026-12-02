use crate::compat::{compatibility, InferenceRequest, ReplayRequest};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize)]
pub struct TimedRequest {
    #[serde(flatten)]
    pub input: ReplayRequest,
    pub arrival_ms: u64,
    pub deadline_ms: u64,
    #[serde(default = "default_output_tokens")]
    pub output_tokens: u32,
}
fn default_output_tokens() -> u32 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub max_wait_ms: u64,
    pub max_batch_size: usize,
    pub min_shared_prefix_tokens: usize,
}

impl TimedRequest {
    fn request(&self) -> InferenceRequest {
        self.input.clone().into()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Rejection {
    pub request_id: String,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Batch {
    pub request_ids: Vec<String>,
    pub formed_at_ms: u64,
    pub shared_prefix_tokens: usize,
    pub estimated_prefill_tokens_saved: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Replay {
    pub batches: Vec<Batch>,
    pub rejections: Vec<Rejection>,
}

/// Greedy deterministic formation: earliest arrival anchors a batch and the
/// first compatible candidates in (arrival, id) order join before its wait cap.
#[must_use]
pub fn replay(mut requests: Vec<TimedRequest>, config: &Config) -> Replay {
    requests.sort_by(|a, b| {
        a.arrival_ms
            .cmp(&b.arrival_ms)
            .then_with(|| a.input.id.cmp(&b.input.id))
    });
    let mut pending = Vec::new();
    let mut batches = Vec::new();
    let mut rejections = Vec::new();
    for request in requests {
        if request.arrival_ms > request.deadline_ms {
            rejections.push(Rejection {
                request_id: request.input.id,
                reason: "deadline_expired_before_arrival".into(),
            });
        } else {
            pending.push(request);
        }
    }
    while !pending.is_empty() {
        let anchor = pending.remove(0);
        let close_at = anchor
            .arrival_ms
            .saturating_add(config.max_wait_ms)
            .min(anchor.deadline_ms);
        let formed_at = close_at;
        let mut members = vec![anchor];
        let mut cursor = 0;
        while cursor < pending.len() && members.len() < config.max_batch_size {
            let candidate = &pending[cursor];
            if candidate.arrival_ms > close_at {
                break;
            }
            let baseline = &members[0];
            let latest = members
                .iter()
                .map(|member| member.deadline_ms)
                .min()
                .unwrap_or(baseline.deadline_ms);
            if candidate.deadline_ms < formed_at || formed_at > latest {
                rejections.push(Rejection {
                    request_id: candidate.input.id.clone(),
                    reason: "deadline_before_batch_formation".into(),
                });
                cursor += 1;
                continue;
            }
            let candidate_request = candidate.request();
            let mut decision = members.iter().map(|member| {
                compatibility(
                    &member.request(),
                    &candidate_request,
                    config.min_shared_prefix_tokens,
                )
            });
            let result = decision.try_fold(usize::MAX, |current, next| {
                next.map(|value| current.min(value.common_prefix_tokens))
            });
            match result {
                Ok(_shared) => {
                    let candidate = pending.remove(cursor);
                    members.push(candidate);
                }
                Err(reason) => {
                    rejections.push(Rejection {
                        request_id: candidate.input.id.clone(),
                        reason: format!("{reason:?}"),
                    });
                    cursor += 1;
                }
            }
        }
        let shared = if members.len() < 2 {
            0
        } else {
            members
                .iter()
                .skip(1)
                .map(|member| {
                    compatibility(&members[0].request(), &member.request(), 0)
                        .map_or(0, |compat| compat.common_prefix_tokens)
                })
                .min()
                .unwrap_or(0)
        };
        let saved = shared as u64 * members.len().saturating_sub(1) as u64;
        batches.push(Batch {
            request_ids: members.into_iter().map(|member| member.input.id).collect(),
            formed_at_ms: formed_at,
            shared_prefix_tokens: shared,
            estimated_prefill_tokens_saved: saved,
        });
    }
    Replay {
        batches,
        rejections,
    }
}

#[cfg(test)]
mod tests {
    use super::{replay, Config, TimedRequest};
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Fixture {
        requests: Vec<TimedRequest>,
    }

    #[test]
    fn fixed_workload_is_deterministic_and_respects_compatibility_and_deadlines() {
        let fixture: Fixture =
            serde_json::from_str(include_str!("../fixtures/workload.json")).unwrap();
        let config = Config {
            max_wait_ms: 10,
            max_batch_size: 8,
            min_shared_prefix_tokens: 2,
        };
        let first = replay(fixture.requests.clone(), &config);
        let second = replay(fixture.requests, &config);

        assert_eq!(
            serde_json::to_value(&first).unwrap(),
            serde_json::to_value(&second).unwrap()
        );
        assert_eq!(first.batches[0].request_ids, ["base", "shared-prefix"]);
        assert_eq!(first.batches[0].shared_prefix_tokens, 3);
        assert_eq!(first.batches[0].estimated_prefill_tokens_saved, 3);
        assert!(first.rejections.iter().any(|item| {
            item.request_id == "different-model-version" && item.reason == "ModelVersionMismatch"
        }));
        assert!(first.rejections.iter().any(|item| {
            item.request_id == "different-decoding" && item.reason == "DecodingParametersMismatch"
        }));
        assert!(first.rejections.iter().any(|item| {
            item.request_id == "tight-deadline" && item.reason == "deadline_before_batch_formation"
        }));
        assert!(first.rejections.iter().any(|item| {
            item.request_id == "after-deadline" && item.reason == "deadline_expired_before_arrival"
        }));
    }
}
