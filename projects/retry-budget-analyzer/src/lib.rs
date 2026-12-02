use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Policy {
    /// Maximum total attempts, including the initial attempt. `None` is unbounded.
    pub max_attempts: Option<u64>,
    pub backoff: Backoff,
    /// Optional duration budget for the complete call, in milliseconds.
    pub deadline_ms: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Backoff {
    pub base_ms: f64,
    pub multiplier: f64,
    pub max_ms: f64,
    /// Absolute additive jitter range [minimum, maximum], in milliseconds.
    #[serde(default)]
    pub jitter_ms: [f64; 2],
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Service {
    pub policy: Policy,
    /// Worst-case duration of one attempt, in milliseconds.
    pub attempt_ms: f64,
    #[serde(default)]
    pub calls: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Config {
    pub root: String,
    pub services: BTreeMap<String, Service>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: String,
    pub service: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ServiceReport {
    pub max_attempts: Option<u64>,
    pub delay_schedule_ms: Option<Vec<f64>>,
    pub amplification: Option<u64>,
    pub worst_case_ms: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PathReport {
    pub path: Vec<String>,
    pub amplification: Option<u64>,
    pub worst_case_ms: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Report {
    pub services: BTreeMap<String, ServiceReport>,
    pub paths: Vec<PathReport>,
    pub diagnostics: Vec<Diagnostic>,
}

fn delay_schedule(policy: &Policy) -> Option<Vec<f64>> {
    let attempts = policy.max_attempts?;
    let retry_count = attempts.saturating_sub(1);
    let mut delays = Vec::with_capacity(usize::try_from(retry_count).ok()?);
    let mut delay = policy.backoff.base_ms.min(policy.backoff.max_ms);
    for _ in 0..retry_count {
        delays.push(delay);
        delay = (delay * policy.backoff.multiplier).min(policy.backoff.max_ms);
    }
    Some(delays)
}

fn analyze_service(
    name: &str,
    service: &Service,
    diagnostics: &mut Vec<Diagnostic>,
) -> ServiceReport {
    let p = &service.policy;
    let b = &p.backoff;
    let mut invalid = false;
    let mut check = |condition: bool, code: &str, message: &str| {
        if condition {
            invalid = true;
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: code.into(),
                service: name.into(),
                message: message.into(),
            });
        }
    };
    check(
        p.max_attempts == Some(0),
        "invalid_attempt_limit",
        "max_attempts must be positive when specified",
    );
    check(
        !service.attempt_ms.is_finite() || service.attempt_ms < 0.0,
        "invalid_attempt_duration",
        "attempt_ms must be finite and nonnegative",
    );
    check(
        !b.base_ms.is_finite() || b.base_ms < 0.0,
        "invalid_backoff_base",
        "base_ms must be finite and nonnegative",
    );
    check(
        !b.max_ms.is_finite() || b.max_ms < 0.0,
        "invalid_backoff_cap",
        "max_ms must be finite and nonnegative",
    );
    check(
        !b.multiplier.is_finite() || b.multiplier < 1.0,
        "invalid_backoff_multiplier",
        "multiplier must be finite and at least one",
    );
    check(
        !b.jitter_ms[0].is_finite()
            || !b.jitter_ms[1].is_finite()
            || b.jitter_ms[0] < 0.0
            || b.jitter_ms[1] < b.jitter_ms[0],
        "invalid_jitter_bounds",
        "jitter_ms must be finite nonnegative [minimum, maximum] bounds",
    );
    check(
        p.deadline_ms.is_some_and(|v| !v.is_finite() || v <= 0.0),
        "invalid_deadline",
        "deadline_ms must be finite and positive when specified",
    );
    if !invalid && b.jitter_ms[0] == b.jitter_ms[1] && b.jitter_ms[1] > 0.0 {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            code: "synchronized_retry_risk".into(),
            service: name.into(),
            message: "fixed jitter gives every client the same retry delay".into(),
        });
    } else if !invalid && b.jitter_ms[1] == 0.0 && p.max_attempts.unwrap_or(1) > 1 {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            code: "synchronized_retry_risk".into(),
            service: name.into(),
            message: "retries have no jitter and may synchronize across clients".into(),
        });
    }
    let schedule = if invalid { None } else { delay_schedule(p) };
    let amplification = if invalid { None } else { p.max_attempts };
    let worst_case_ms = match (schedule.as_ref(), p.max_attempts) {
        (Some(delays), Some(attempts)) if !invalid => Some(
            service.attempt_ms * attempts as f64
                + delays.iter().sum::<f64>()
                + attempts.saturating_sub(1) as f64 * b.jitter_ms[1],
        ),
        _ => None,
    };
    if !invalid && p.max_attempts.is_none() {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            code: "unbounded_amplification".into(),
            service: name.into(),
            message: "unbounded attempts produce unbounded load amplification and delay".into(),
        });
    }
    if let (Some(worst), Some(deadline)) = (worst_case_ms, p.deadline_ms) {
        if worst > deadline {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                code: "deadline_overrun".into(),
                service: name.into(),
                message: format!("worst-case duration {worst} ms exceeds deadline {deadline} ms"),
            });
        }
    }
    ServiceReport {
        max_attempts: p.max_attempts,
        delay_schedule_ms: schedule,
        amplification,
        worst_case_ms,
    }
}

pub fn analyze(config: &Config) -> Report {
    let mut diagnostics = Vec::new();
    let reports: BTreeMap<_, _> = config
        .services
        .iter()
        .map(|(name, service)| {
            (
                name.clone(),
                analyze_service(name, service, &mut diagnostics),
            )
        })
        .collect();
    let mut paths = Vec::new();
    let mut visiting = BTreeSet::new();
    let mut path = Vec::new();
    walk(
        &config.root,
        config,
        &reports,
        &mut visiting,
        &mut path,
        1,
        0.0,
        &mut paths,
        &mut diagnostics,
    );
    if let Some(root) = config.services.get(&config.root) {
        if let Some(deadline) = root.policy.deadline_ms {
            for path_report in &paths {
                if let Some(worst) = path_report.worst_case_ms {
                    if worst > deadline {
                        diagnostics.push(Diagnostic {
                            severity: Severity::Warning,
                            code: "deadline_overrun".into(),
                            service: config.root.clone(),
                            message: format!(
                                "nested path {} takes {worst} ms, exceeding root deadline {deadline} ms",
                                path_report.path.join(" -> ")
                            ),
                        });
                    }
                }
            }
        }
    }
    diagnostics
        .sort_by(|a, b| (&a.service, &a.code, &a.message).cmp(&(&b.service, &b.code, &b.message)));
    Report {
        services: reports,
        paths,
        diagnostics,
    }
}

#[allow(clippy::too_many_arguments)]
fn walk(
    name: &str,
    config: &Config,
    reports: &BTreeMap<String, ServiceReport>,
    visiting: &mut BTreeSet<String>,
    path: &mut Vec<String>,
    amplification: u64,
    delay: f64,
    paths: &mut Vec<PathReport>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let Some(service) = config.services.get(name) else {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            code: "unknown_service".into(),
            service: name.into(),
            message: "referenced service is not defined".into(),
        });
        return;
    };
    if !visiting.insert(name.into()) {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            code: "call_cycle".into(),
            service: name.into(),
            message: "call graph contains a cycle".into(),
        });
        return;
    }
    path.push(name.into());
    let report = &reports[name];
    let attempts = report.amplification;
    let next_amplification = attempts.and_then(|a| amplification.checked_mul(a));
    let next_delay = report.worst_case_ms.map(|d| delay + d);
    if !service.calls.is_empty() {
        for child in &service.calls {
            walk(
                child,
                config,
                reports,
                visiting,
                path,
                next_amplification.unwrap_or(0),
                next_delay.unwrap_or(f64::INFINITY),
                paths,
                diagnostics,
            );
        }
    } else {
        paths.push(PathReport {
            path: path.clone(),
            amplification: next_amplification,
            worst_case_ms: next_delay,
        });
    }
    path.pop();
    visiting.remove(name);
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Simulation {
    pub seed: u64,
    pub samples: usize,
    pub delays_ms: Vec<Vec<f64>>,
    pub min_total_ms: f64,
    pub max_total_ms: f64,
}

pub fn simulate(policy: &Policy, samples: usize, seed: u64) -> Simulation {
    let schedule = delay_schedule(policy).unwrap_or_default();
    let mut state = seed;
    let mut delays_ms = Vec::with_capacity(samples);
    let mut min_total_ms = f64::INFINITY;
    let mut max_total_ms: f64 = 0.0;
    for _ in 0..samples {
        let mut delays = Vec::with_capacity(schedule.len());
        let mut total = 0.0;
        for delay in &schedule {
            state = state.wrapping_add(0x9e3779b97f4a7c15);
            let mut value = state;
            value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
            value ^= value >> 31;
            let unit = (value >> 11) as f64 / ((1u64 << 53) as f64);
            let jitter = policy.backoff.jitter_ms[0]
                + unit * (policy.backoff.jitter_ms[1] - policy.backoff.jitter_ms[0]);
            let sampled = delay + jitter;
            total += sampled;
            delays.push(sampled);
        }
        min_total_ms = min_total_ms.min(total);
        max_total_ms = max_total_ms.max(total);
        delays_ms.push(delays);
    }
    if samples == 0 {
        min_total_ms = 0.0;
    }
    Simulation {
        seed,
        samples,
        delays_ms,
        min_total_ms,
        max_total_ms,
    }
}
