use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scenario {
    pub version: u32,
    pub seed: u64,
    pub max_events: u64,
    pub operations: Vec<Operation>,
    #[serde(default)]
    pub rules: Vec<FaultRule>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Operation {
    pub id: String,
    pub target: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FaultRule {
    pub id: String,
    pub selector: String,
    pub kind: FaultKind,
    /// Probability in millionths, from 0 through 1,000,000.
    pub probability_ppm: u32,
    #[serde(default)]
    pub value_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultKind {
    Delay,
    Drop,
    Restart,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TraceEvent {
    pub sequence: u64,
    pub time_ms: u64,
    pub causal_id: String,
    pub operation_id: String,
    pub target: String,
    pub event: String,
    pub outcome: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Metrics {
    pub operations: u64,
    pub failures: u64,
    pub recoveries: u64,
    pub total_delay_ms: u64,
    pub timeouts: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Replay {
    pub seed: u64,
    pub events: Vec<TraceEvent>,
    pub metrics: Metrics,
}

#[derive(Debug)]
pub enum ScenarioError {
    Invalid(String),
    Json(serde_json::Error),
    EventLimit,
}

impl fmt::Display for ScenarioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => write!(f, "invalid scenario: {message}"),
            Self::Json(error) => write!(f, "scenario JSON: {error}"),
            Self::EventLimit => write!(f, "scenario exceeded its event limit"),
        }
    }
}
impl std::error::Error for ScenarioError {}
impl From<serde_json::Error> for ScenarioError {
    fn from(value: serde_json::Error) -> Self { Self::Json(value) }
}

impl Scenario {
    pub fn from_jsonl(input: &str) -> Result<Self, ScenarioError> {
        let mut lines = input.lines().filter(|line| !line.trim().is_empty());
        let header = lines.next().ok_or_else(|| ScenarioError::Invalid("missing header".into()))?;
        let mut scenario: Self = serde_json::from_str(header)?;
        for line in lines {
            scenario.rules.push(serde_json::from_str(line)?);
        }
        scenario.validate()?;
        Ok(scenario)
    }

    pub fn to_jsonl(&self) -> Result<String, ScenarioError> {
        let mut output = serde_json::to_string(self)?;
        output.push('\n');
        for rule in &self.rules {
            output.push_str(&serde_json::to_string(rule)?);
            output.push('\n');
        }
        Ok(output)
    }

    pub fn validate(&self) -> Result<(), ScenarioError> {
        if self.version != 1 { return Err(ScenarioError::Invalid("only format version 1 is supported".into())); }
        if self.max_events == 0 { return Err(ScenarioError::Invalid("max_events must be positive".into())); }
        if self.operations.is_empty() { return Err(ScenarioError::Invalid("at least one operation is required".into())); }
        let mut ids = std::collections::BTreeSet::new();
        for operation in &self.operations {
            if operation.id.is_empty() || operation.target.is_empty() || !ids.insert(&operation.id) {
                return Err(ScenarioError::Invalid("operation ids and targets must be nonempty and operation ids unique".into()));
            }
        }
        for rule in &self.rules {
            if rule.id.is_empty() || rule.selector.is_empty() || rule.probability_ppm > 1_000_000 {
                return Err(ScenarioError::Invalid("rules need ids, selectors, and probability_ppm <= 1000000".into()));
            }
        }
        Ok(())
    }

    pub fn replay(&self) -> Result<Replay, ScenarioError> {
        self.validate()?;
        let mut rng = SplitMix64(self.seed);
        let mut now = 0_u64;
        let mut events = Vec::new();
        let mut metrics = Metrics::default();
        let mut sequence = 0_u64;
        let mut push = |time_ms: u64, causal_id: String, operation_id: String, target: String, event: &str, outcome: &str| -> Result<(), ScenarioError> {
            if sequence >= self.max_events { return Err(ScenarioError::EventLimit); }
            events.push(TraceEvent { sequence, time_ms, causal_id, operation_id, target, event: event.into(), outcome: outcome.into() });
            sequence += 1;
            Ok(())
        };
        for operation in &self.operations {
            metrics.operations += 1;
            let causal_id = format!("{}:{}", self.seed, operation.id);
            push(now, causal_id.clone(), operation.id.clone(), operation.target.clone(), "start", "running")?;
            let mut delay = 0_u64;
            let mut dropped = false;
            let mut restarted = false;
            for rule in self.rules.iter().filter(|rule| rule.selector == "*" || rule.selector == operation.target) {
                if (rng.next() % 1_000_000) >= u64::from(rule.probability_ppm) { continue; }
                match rule.kind {
                    FaultKind::Delay => delay = delay.saturating_add(rule.value_ms),
                    FaultKind::Drop => dropped = true,
                    FaultKind::Restart => restarted = true,
                }
            }
            let timed_out = operation.timeout_ms.is_some_and(|timeout| delay > timeout);
            if delay > 0 {
                now = now.saturating_add(delay);
                metrics.total_delay_ms = metrics.total_delay_ms.saturating_add(delay);
                push(now, causal_id.clone(), operation.id.clone(), operation.target.clone(), "delay", "applied")?;
            }
            if restarted {
                metrics.failures += 1;
                push(now, causal_id.clone(), operation.id.clone(), operation.target.clone(), "restart", "process_failed")?;
                metrics.recoveries += 1;
                push(now, causal_id.clone(), operation.id.clone(), operation.target.clone(), "recovery", "restarted")?;
            }
            let (event, outcome) = if dropped { ("drop", "failed") } else if timed_out { ("timeout", "failed") } else { ("complete", "succeeded") };
            if dropped || timed_out { metrics.failures += 1; }
            if timed_out { metrics.timeouts += 1; }
            push(now, causal_id, operation.id.clone(), operation.target.clone(), event, outcome)?;
        }
        Ok(Replay { seed: self.seed, events, metrics })
    }
}

impl Replay {
    pub fn to_jsonl(&self) -> Result<String, serde_json::Error> {
        self.events.iter().map(serde_json::to_string).collect::<Result<Vec<_>, _>>().map(|lines| {
            let mut output = lines.join("\n");
            output.push('\n');
            output
        })
    }
}

pub fn generate(seed: u64, operations: usize, max_events: u64) -> Scenario {
    Scenario { version: 1, seed, max_events, operations: (0..operations).map(|index| Operation { id: format!("op-{index:04}"), target: format!("worker-{}", index % 3), timeout_ms: Some(50) }).collect(), rules: vec![
        FaultRule { id: "latency".into(), selector: "*".into(), kind: FaultKind::Delay, probability_ppm: 180_000, value_ms: 25 },
        FaultRule { id: "drop".into(), selector: "worker-1".into(), kind: FaultKind::Drop, probability_ppm: 80_000, value_ms: 0 },
        FaultRule { id: "restart".into(), selector: "worker-2".into(), kind: FaultKind::Restart, probability_ppm: 50_000, value_ms: 0 },
    ] }
}

struct SplitMix64(u64);
impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
        value ^ (value >> 31)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_jsonl_replays_byte_identically_and_respects_event_bound() {
        let scenario = generate(284, 40, 400);
        let encoded = scenario.to_jsonl().unwrap();
        let parsed = Scenario::from_jsonl(&encoded).unwrap();
        let first = parsed.replay().unwrap().to_jsonl().unwrap();
        let second = parsed.replay().unwrap().to_jsonl().unwrap();
        assert_eq!(first, second);
        assert!(parsed.replay().unwrap().events.len() <= 400);
    }

    #[test]
    fn operation_overflow_fails_at_configured_limit() {
        let mut scenario = generate(1, 2, 1);
        assert!(matches!(scenario.replay(), Err(ScenarioError::EventLimit)));
        scenario.max_events = 0;
        assert!(scenario.validate().is_err());
    }
}
