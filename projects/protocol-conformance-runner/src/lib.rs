use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path, time::Instant};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub version: u32,
    pub name: String,
    pub max_steps: usize,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub id: String,
    pub request: Request,
    #[serde(default)]
    pub expect: Expectations,
    #[serde(default)]
    pub extract: BTreeMap<String, String>,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default = "default_deadline")]
    pub deadline_ms: u64,
}

fn default_deadline() -> u64 {
    1000
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Value,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Expectations {
    pub status: Option<Matcher>,
    #[serde(default)]
    pub headers: BTreeMap<String, Matcher>,
    pub body: Option<Matcher>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(
    tag = "op",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Matcher {
    Equals(Value),
    Exists(bool),
    Contains(Value),
    Regex(String),
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub status: u16,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    pub body: Value,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    pub request: Request,
    pub response: Response,
    #[serde(default)]
    pub delay_ms: u64,
}

pub trait Adapter {
    fn exchange(&mut self, request: &Request) -> Result<Response, FailureKind>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    Timeout,
    MalformedResponse,
    ResponseTooLarge,
    AdapterError,
    AssertionFailed,
    InvalidTransition,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct AssertionFailure {
    pub step: String,
    pub target: String,
    pub operator: String,
    pub expected: Value,
    pub actual: Value,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Trace {
    pub step: String,
    pub request: Request,
    pub response: Option<Response>,
    pub outcome: String,
    pub elapsed_ms: u128,
    pub variables: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Report {
    pub scenario: String,
    pub passed: bool,
    pub failure: Option<FailureKind>,
    pub assertions: Vec<AssertionFailure>,
    pub trace: Vec<Trace>,
}

pub fn parse_scenario(input: &str) -> Result<Scenario, String> {
    let scenario: Scenario =
        serde_json::from_str(input).map_err(|e| format!("invalid scenario JSON: {e}"))?;
    validate(&scenario)?;
    Ok(scenario)
}

pub fn validate(s: &Scenario) -> Result<(), String> {
    if s.version != 1 {
        return Err(format!("unsupported scenario version {}", s.version));
    }
    if s.name.trim().is_empty() {
        return Err("scenario name must not be empty".into());
    }
    if s.steps.is_empty() || s.max_steps == 0 || s.max_steps < s.steps.len() {
        return Err("max_steps must be positive and at least the number of declared steps".into());
    }
    let mut ids = std::collections::BTreeSet::new();
    for step in &s.steps {
        if step.id.trim().is_empty() || !ids.insert(step.id.clone()) {
            return Err(format!("empty or duplicate step id '{}'", step.id));
        }
        if step.deadline_ms == 0 {
            return Err(format!("step '{}' deadline_ms must be positive", step.id));
        }
        for pointer in step.extract.values() {
            if !pointer.starts_with('/') {
                return Err(format!(
                    "step '{}' extraction must be a JSON pointer",
                    step.id
                ));
            }
        }
    }
    for step in &s.steps {
        if step.next.as_ref().is_some_and(|id| !ids.contains(id)) {
            return Err(format!("step '{}' transitions to unknown step", step.id));
        }
    }
    Ok(())
}

pub struct CapturedAdapter {
    exchanges: Vec<Exchange>,
    cursor: usize,
}
impl CapturedAdapter {
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, String> {
        let data = fs::read(path).map_err(|e| e.to_string())?;
        let exchanges = serde_json::from_slice(&data)
            .map_err(|e| format!("malformed captured exchanges: {e}"))?;
        Ok(Self {
            exchanges,
            cursor: 0,
        })
    }
    pub fn from_exchanges(exchanges: Vec<Exchange>) -> Self {
        Self {
            exchanges,
            cursor: 0,
        }
    }
}
impl Adapter for CapturedAdapter {
    fn exchange(&mut self, request: &Request) -> Result<Response, FailureKind> {
        let exchange = self
            .exchanges
            .get(self.cursor)
            .ok_or(FailureKind::AdapterError)?;
        if exchange.request.method != request.method
            || exchange.request.path != request.path
            || exchange.request.body != request.body
        {
            return Err(FailureKind::AdapterError);
        }
        self.cursor += 1;
        if exchange.delay_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(exchange.delay_ms));
        }
        Ok(exchange.response.clone())
    }
}

pub fn run(s: &Scenario, adapter: &mut dyn Adapter, response_limit: usize) -> Report {
    let mut report = Report {
        scenario: s.name.clone(),
        passed: true,
        failure: None,
        assertions: vec![],
        trace: vec![],
    };
    let mut variables = BTreeMap::new();
    let mut current = Some(s.steps[0].id.clone());
    let mut count = 0;
    while let Some(id) = current {
        if count >= s.max_steps {
            report.failure = Some(FailureKind::InvalidTransition);
            break;
        }
        count += 1;
        let Some(step) = s.steps.iter().find(|step| step.id == id) else {
            report.failure = Some(FailureKind::InvalidTransition);
            break;
        };
        let request = step.request.clone();
        let started = Instant::now();
        let response = adapter.exchange(&request);
        let elapsed = started.elapsed().as_millis();
        let result = match response {
            Err(error) => Err(error),
            Ok(_response) if elapsed > step.deadline_ms as u128 => Err(FailureKind::Timeout),
            Ok(response) => {
                let serialized = serde_json::to_vec(&response).unwrap_or_default();
                if serialized.len() > response_limit {
                    Err(FailureKind::ResponseTooLarge)
                } else if !(100..=599).contains(&response.status) {
                    Err(FailureKind::MalformedResponse)
                } else {
                    check(step, &response, &mut report.assertions);
                    Ok(response)
                }
            }
        };
        match result {
            Err(error) => {
                report.failure = Some(error);
                report.trace.push(Trace {
                    step: id,
                    request,
                    response: None,
                    outcome: format!("{:?}", error).to_lowercase(),
                    elapsed_ms: elapsed,
                    variables,
                });
                break;
            }
            Ok(response) => {
                for (name, pointer) in &step.extract {
                    if let Some(value) = response.body.pointer(pointer) {
                        variables.insert(name.clone(), value.clone());
                    }
                }
                let failed = report.assertions.iter().any(|a| a.step == step.id);
                report.trace.push(Trace {
                    step: id,
                    request,
                    response: Some(response),
                    outcome: if failed { "assertion_failed" } else { "passed" }.into(),
                    elapsed_ms: elapsed,
                    variables: variables.clone(),
                });
                if failed {
                    report.failure = Some(FailureKind::AssertionFailed);
                    break;
                }
                current = step.next.clone();
            }
        }
    }
    report.passed = report.failure.is_none();
    report
}

fn check(step: &Step, response: &Response, failures: &mut Vec<AssertionFailure>) {
    let mut checks = Vec::new();
    if let Some(matcher) = &step.expect.status {
        checks.push(("status".to_string(), matcher, Value::from(response.status)));
    }
    for (name, matcher) in &step.expect.headers {
        let actual = response
            .headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| Value::String(value.clone()))
            .unwrap_or(Value::Null);
        checks.push((format!("header:{name}"), matcher, actual));
    }
    if let Some(matcher) = &step.expect.body {
        checks.push(("body".to_string(), matcher, response.body.clone()));
    }
    for (target, matcher, actual) in checks {
        if !matches(matcher, &actual) {
            failures.push(AssertionFailure {
                step: step.id.clone(),
                target,
                operator: match matcher {
                    Matcher::Equals(_) => "equals",
                    Matcher::Exists(_) => "exists",
                    Matcher::Contains(_) => "contains",
                    Matcher::Regex(_) => "regex",
                }
                .into(),
                expected: matcher_value(matcher),
                actual,
            });
        }
    }
}
fn matcher_value(m: &Matcher) -> Value {
    match m {
        Matcher::Equals(v) | Matcher::Contains(v) => v.clone(),
        Matcher::Exists(v) => Value::Bool(*v),
        Matcher::Regex(v) => Value::String(v.clone()),
    }
}
fn matches(m: &Matcher, actual: &Value) -> bool {
    match m {
        Matcher::Equals(v) => actual == v,
        Matcher::Exists(v) => (!actual.is_null()) == *v,
        Matcher::Contains(v) => {
            actual
                .as_str()
                .is_some_and(|s| v.as_str().is_some_and(|part| s.contains(part)))
                || actual.as_array().is_some_and(|a| a.contains(v))
        }
        Matcher::Regex(pattern) => actual
            .as_str()
            .is_some_and(|s| Regex::new(pattern).is_ok_and(|r| r.is_match(s))),
    }
}

pub fn compare_reports(baseline: &Report, candidate: &Report) -> Value {
    let differences = if serde_json::to_value(baseline).ok() == serde_json::to_value(candidate).ok()
    {
        Vec::<String>::new()
    } else {
        vec!["execution report differs from baseline".to_string()]
    };
    serde_json::json!({"compatible": differences.is_empty(), "differences": differences})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scenario() -> Scenario {
        parse_scenario(r#"{"version":1,"name":"session","max_steps":3,"steps":[{"id":"start","request":{"method":"POST","path":"/session","body":{}},"expect":{"status":{"op":"equals","value":201}},"extract":{"token":"/token"},"next":"finish"},{"id":"finish","request":{"method":"GET","path":"/session","body":{}},"expect":{"status":{"op":"equals","value":200}},"extract":{}}]}"#).unwrap()
    }

    fn captures(delay_ms: u64, status: u16) -> CapturedAdapter {
        let request = |method: &str, path: &str| Request {
            method: method.into(),
            path: path.into(),
            headers: BTreeMap::new(),
            body: serde_json::json!({}),
        };
        CapturedAdapter::from_exchanges(vec![
            Exchange {
                request: request("POST", "/session"),
                response: Response {
                    status,
                    headers: BTreeMap::new(),
                    body: serde_json::json!({"token":"abc"}),
                },
                delay_ms,
            },
            Exchange {
                request: request("GET", "/session"),
                response: Response {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: serde_json::json!({}),
                },
                delay_ms: 0,
            },
        ])
    }

    #[test]
    fn transitions_extracts_and_repeats_deterministically() {
        let s = scenario();
        let first = run(&s, &mut captures(0, 201), 4096);
        let second = run(&s, &mut captures(0, 201), 4096);
        assert!(first.passed);
        assert_eq!(first.trace[1].variables["token"], "abc");
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        assert_eq!(compare_reports(&first, &second)["compatible"], true);
    }

    #[test]
    fn timeout_and_malformed_status_have_stable_failures() {
        let mut s = scenario();
        s.steps[0].deadline_ms = 1;
        assert_eq!(
            run(&s, &mut captures(10, 201), 4096).failure,
            Some(FailureKind::Timeout)
        );
        s.steps[0].deadline_ms = 100;
        assert_eq!(
            run(&s, &mut captures(0, 700), 4096).failure,
            Some(FailureKind::MalformedResponse)
        );
    }

    #[test]
    fn validation_and_baseline_comparison_detect_behavior_change() {
        assert!(parse_scenario(r#"{"version":2,"name":"bad","max_steps":1,"steps":[]}"#).is_err());
        let good = run(&scenario(), &mut captures(0, 201), 4096);
        let bad = run(&scenario(), &mut captures(0, 500), 4096);
        assert_eq!(compare_reports(&good, &bad)["compatible"], false);
    }
}
