use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationError {
    InvalidMethod(String),
    InvalidHeader(String),
    EmptyMatch,
}
impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ValidationError {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RequestMetadata {
    pub method: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}
impl RequestMetadata {
    pub fn new(
        method: impl Into<String>,
        headers: BTreeMap<String, String>,
    ) -> Result<Self, ValidationError> {
        let request = Self {
            method: method.into(),
            headers,
        };
        validate_method(&request.method)?;
        for name in request.headers.keys() {
            validate_header_name(name)?;
        }
        Ok(request)
    }

    pub fn validate(&self) -> Result<(), ValidationError> {
        validate_method(&self.method)?;
        for name in self.headers.keys() {
            validate_header_name(name)?;
        }
        Ok(())
    }
}

fn validate_method(method: &str) -> Result<(), ValidationError> {
    let bytes = method.as_bytes();
    if bytes.len() < 3
        || bytes[0] != b'/'
        || bytes[1..].iter().filter(|&&b| b == b'/').count() != 1
        || bytes[1..].iter().any(|b| {
            !b.is_ascii_alphanumeric() && *b != b'.' && *b != b'_' && *b != b'-' && *b != b'/'
        })
        || bytes.last() == Some(&b'/')
    {
        return Err(ValidationError::InvalidMethod(method.into()));
    }
    Ok(())
}

fn validate_method_prefix(method: &str) -> Result<(), ValidationError> {
    if let Some(service) = method.strip_suffix('/') {
        if service.len() > 1
            && service.starts_with('/')
            && !service[1..].contains('/')
            && service[1..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
        {
            return Ok(());
        }
        return Err(ValidationError::InvalidMethod(method.into()));
    }
    validate_method(method)
}
fn validate_header_name(name: &str) -> Result<(), ValidationError> {
    if name.is_empty()
        || !name.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_' || b == b'.'
        })
        || name.starts_with(':')
    {
        return Err(ValidationError::InvalidHeader(name.into()));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum MatchValue {
    Exact(String),
    Prefix(String),
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoutePolicy {
    pub name: String,
    #[serde(default)]
    pub methods: Vec<MatchValue>,
    #[serde(default)]
    pub headers: BTreeMap<String, MatchValue>,
    pub backends: Vec<Backend>,
}
impl RoutePolicy {
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.methods.is_empty() && self.headers.is_empty() {
            return Err(ValidationError::EmptyMatch);
        }
        for method in &self.methods {
            match method {
                MatchValue::Exact(value) => validate_method(value)?,
                MatchValue::Prefix(value) => validate_method_prefix(value)?,
            }
        }
        for name in self.headers.keys() {
            validate_header_name(name)?;
        }
        if self.name.trim().is_empty() {
            return Err(ValidationError::InvalidHeader(
                "policy name must not be empty".into(),
            ));
        }
        let mut ids = std::collections::BTreeSet::new();
        if self
            .backends
            .iter()
            .any(|backend| backend.id.trim().is_empty() || !ids.insert(&backend.id))
        {
            return Err(ValidationError::InvalidHeader(
                "backend ids must be non-empty and unique within a policy".into(),
            ));
        }
        for expected in self.headers.values() {
            let (MatchValue::Prefix(value) | MatchValue::Exact(value)) = expected;
            if value.is_empty() {
                return Err(ValidationError::InvalidHeader(
                    "header match value must not be empty".into(),
                ));
            }
        }
        Ok(())
    }
    fn matches(&self, request: &RequestMetadata) -> bool {
        let method_ok = self.methods.is_empty()
            || self.methods.iter().any(|m| {
                matches_value(
                    match m {
                        MatchValue::Exact(v) | MatchValue::Prefix(v) => v,
                    },
                    &request.method,
                    m,
                )
            });
        method_ok
            && self.headers.iter().all(|(name, expected)| {
                request.headers.get(name).is_some_and(|actual| {
                    matches_value(
                        match expected {
                            MatchValue::Exact(v) | MatchValue::Prefix(v) => v,
                        },
                        actual,
                        expected,
                    )
                })
            })
    }
}
fn matches_value(expected: &str, actual: &str, rule: &MatchValue) -> bool {
    match rule {
        MatchValue::Exact(_) => actual == expected,
        MatchValue::Prefix(_) => actual.starts_with(expected),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Backend {
    pub id: String,
    pub weight: u32,
    #[serde(default = "default_capacity")]
    pub capacity: u32,
    #[serde(default = "default_true")]
    pub healthy: bool,
}
fn default_capacity() -> u32 {
    u32::MAX
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimulationInput {
    pub request: RequestMetadata,
    pub request_key: String,
    pub policies: Vec<RoutePolicy>,
}
impl SimulationInput {
    pub fn validate(&self) -> Result<(), ValidationError> {
        self.request.validate()?;
        for policy in &self.policies {
            policy.validate()?;
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackendRejection {
    pub backend: String,
    pub reason: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoutingDecision {
    pub selected_backend: Option<String>,
    pub matched_policy: Option<String>,
    pub reason: Option<String>,
    pub rejections: Vec<BackendRejection>,
}

pub fn route(input: &SimulationInput) -> RoutingDecision {
    if let Err(error) = input.validate() {
        return RoutingDecision {
            selected_backend: None,
            matched_policy: None,
            reason: Some(format!("invalid_input: {error}")),
            rejections: vec![],
        };
    }
    let Some(policy) = input.policies.iter().find(|p| p.matches(&input.request)) else {
        return RoutingDecision {
            selected_backend: None,
            matched_policy: None,
            reason: Some("no_policy_match".into()),
            rejections: vec![],
        };
    };
    let mut eligible = Vec::new();
    let mut rejections = Vec::new();
    for backend in &policy.backends {
        let reason = if !backend.healthy {
            Some("unhealthy")
        } else if backend.capacity == 0 {
            Some("no_capacity")
        } else if backend.weight == 0 {
            Some("zero_weight")
        } else {
            None
        };
        if let Some(reason) = reason {
            rejections.push(BackendRejection {
                backend: backend.id.clone(),
                reason: reason.into(),
            });
        } else {
            eligible.push(backend);
        }
    }
    if eligible.is_empty() {
        let all_unhealthy =
            !policy.backends.is_empty() && policy.backends.iter().all(|b| !b.healthy);
        return RoutingDecision {
            selected_backend: None,
            matched_policy: Some(policy.name.clone()),
            reason: Some(
                if all_unhealthy {
                    "all_backends_unhealthy"
                } else {
                    "no_eligible_backend"
                }
                .into(),
            ),
            rejections,
        };
    }
    let total: u64 = eligible.iter().map(|b| u64::from(b.weight)).sum();
    let mut point = stable_hash(&input.request_key) % total;
    for backend in eligible {
        if point < u64::from(backend.weight) {
            return RoutingDecision {
                selected_backend: Some(backend.id.clone()),
                matched_policy: Some(policy.name.clone()),
                reason: None,
                rejections,
            };
        }
        point -= u64::from(backend.weight);
    }
    unreachable!("positive total weight guarantees a selection")
}

// FNV-1a 64-bit: fixed algorithm and constants make assignment stable across platforms and runs.
pub fn stable_hash(key: &str) -> u64 {
    key.as_bytes()
        .iter()
        .fold(0xcbf29ce484222325u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn policy(backends: Vec<Backend>) -> RoutePolicy {
        RoutePolicy {
            name: "inference".into(),
            methods: vec![MatchValue::Exact("/infer.v1/Run".into())],
            headers: BTreeMap::from([("x-model".into(), MatchValue::Prefix("small".into()))]),
            backends,
        }
    }
    fn backend(id: &str, weight: u32, healthy: bool) -> Backend {
        Backend {
            id: id.into(),
            weight,
            capacity: 10,
            healthy,
        }
    }
    fn input(key: &str, policies: Vec<RoutePolicy>) -> SimulationInput {
        SimulationInput {
            request: RequestMetadata::new(
                "/infer.v1/Run",
                BTreeMap::from([("x-model".into(), "small-7b".into())]),
            )
            .unwrap(),
            request_key: key.into(),
            policies,
        }
    }
    #[test]
    fn validates_and_matches_typed_metadata() {
        assert!(RequestMetadata::new("infer.Run", BTreeMap::new()).is_err());
        assert!(RequestMetadata::new(
            "/infer.Run",
            BTreeMap::from([("X-Model".into(), "x".into())])
        )
        .is_err());
        assert_eq!(
            route(&input("stable", vec![policy(vec![backend("a", 1, true)])]))
                .selected_backend
                .as_deref(),
            Some("a")
        );
    }
    #[test]
    fn stable_weighting_filters_unhealthy_and_explains_exclusions() {
        let p = policy(vec![
            backend("dead", 100, false),
            backend("a", 1, true),
            backend("b", 3, true),
        ]);
        let a = route(&input("same-key", vec![p.clone()]));
        assert_eq!(a, route(&input("same-key", vec![p.clone()])));
        assert_eq!(a.rejections[0].reason, "unhealthy");
        let mut counts = [0usize; 2];
        for i in 0..4000 {
            let d = route(&input(&format!("request-{i}"), vec![p.clone()]));
            counts[usize::from(d.selected_backend.as_deref() == Some("b"))] += 1;
        }
        assert!((counts[1] as f64 / 4000.0 - 0.75).abs() < 0.04);
    }
    #[test]
    fn distinguishes_no_match_all_unhealthy_and_capacity() {
        assert_eq!(
            route(&input("k", vec![])).reason.as_deref(),
            Some("no_policy_match")
        );
        let d = route(&input("k", vec![policy(vec![backend("a", 1, false)])]));
        assert_eq!(d.reason.as_deref(), Some("all_backends_unhealthy"));
        let d = route(&input(
            "k",
            vec![policy(vec![Backend {
                capacity: 0,
                ..backend("a", 1, true)
            }])],
        ));
        assert_eq!(d.rejections[0].reason, "no_capacity");
    }
}
