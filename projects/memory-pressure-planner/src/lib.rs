use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workload {
    pub name: String,
    /// Configured cgroup memory.max in bytes. This is not a demand estimate.
    pub memory_limit_bytes: u64,
    /// Private/anonymous working set at each integer simulation step.
    pub working_set_bytes: Vec<u64>,
    /// File cache at each step; a fraction may be reclaimed under pressure.
    #[serde(default)]
    pub page_cache_bytes: Vec<u64>,
    #[serde(default = "default_reclaimability")]
    pub cache_reclaimability: f64,
}
fn default_reclaimability() -> f64 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scenario {
    pub workloads: Vec<Workload>,
    /// Non-workload demand charged to the same parent cgroup, in bytes per step.
    #[serde(default)]
    pub competing_demand_bytes: Vec<u64>,
    #[serde(default = "default_steps")]
    pub steps: usize,
    /// Fraction of reclaimable cache removed per step, in [0,1].
    #[serde(default = "default_reclaim_rate")]
    pub reclaim_rate: f64,
    /// Consecutive samples above capacity required to flag an OOM-risk episode.
    #[serde(default = "default_hysteresis")]
    pub hysteresis_steps: usize,
    /// Optional parent cgroup limit. If absent, workload limits are evaluated individually.
    #[serde(default)]
    pub parent_limit_bytes: Option<u64>,
}
fn default_steps() -> usize {
    8
}
fn default_reclaim_rate() -> f64 {
    0.5
}
fn default_hysteresis() -> usize {
    2
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResultSummary {
    pub valid: bool,
    pub errors: Vec<String>,
    pub configured_limits_bytes: u64,
    pub peak_observed_demand_bytes: u64,
    pub peak_unreclaimed_demand_bytes: u64,
    pub minimum_headroom_bytes: i64,
    pub risk_score: f64,
    pub oom_risk_steps: Vec<usize>,
    pub dominant_assumptions: Vec<Sensitivity>,
    pub trace: Vec<StepResult>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepResult {
    pub step: usize,
    pub configured_limit_bytes: u64,
    pub observed_demand_bytes: u64,
    pub reclaimed_bytes: u64,
    pub residual_demand_bytes: u64,
    pub headroom_bytes: i64,
    pub over_limit: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sensitivity {
    pub assumption: String,
    pub risk_delta: f64,
}

pub fn validate(s: &Scenario) -> Vec<String> {
    let mut e = Vec::new();
    if s.steps == 0 || s.steps > 100_000 {
        e.push("steps must be in 1..=100000".into());
    }
    if s.hysteresis_steps == 0 {
        e.push("hysteresis_steps must be positive".into());
    }
    if !s.reclaim_rate.is_finite() || !(0.0..=1.0).contains(&s.reclaim_rate) {
        e.push("reclaim_rate must be finite and in [0,1]".into());
    }
    if s.parent_limit_bytes == Some(0) {
        e.push("parent_limit_bytes must be positive".into());
    }
    let mut names = BTreeSet::new();
    for w in &s.workloads {
        if w.name.trim().is_empty() || !names.insert(w.name.as_str()) {
            e.push(format!("workload name is empty or duplicated: {}", w.name));
        }
        if w.memory_limit_bytes == 0 {
            e.push(format!("{} memory_limit_bytes must be positive", w.name));
        }
        if w.working_set_bytes.len() < s.steps
            || (!w.page_cache_bytes.is_empty() && w.page_cache_bytes.len() < s.steps)
        {
            e.push(format!("{} demand series shorter than steps", w.name));
        }
        if !w.cache_reclaimability.is_finite() || !(0.0..=1.0).contains(&w.cache_reclaimability) {
            e.push(format!(
                "{} cache_reclaimability must be finite and in [0,1]",
                w.name
            ));
        }
    }
    if !s.competing_demand_bytes.is_empty() && s.competing_demand_bytes.len() < s.steps {
        e.push("competing_demand_bytes shorter than steps".into());
    }
    e
}

fn simulate_core(s: &Scenario) -> ResultSummary {
    let errors = validate(s);
    if !errors.is_empty() {
        return ResultSummary {
            valid: false,
            errors,
            configured_limits_bytes: 0,
            peak_observed_demand_bytes: 0,
            peak_unreclaimed_demand_bytes: 0,
            minimum_headroom_bytes: 0,
            risk_score: 0.0,
            oom_risk_steps: vec![],
            dominant_assumptions: vec![],
            trace: vec![],
        };
    }
    let configured = s.parent_limit_bytes.unwrap_or_else(|| {
        s.workloads
            .iter()
            .map(|w| w.memory_limit_bytes)
            .fold(0u64, u64::saturating_add)
    });
    let mut trace = Vec::with_capacity(s.steps);
    let (mut peak_observed, mut peak_residual, mut min_headroom) = (0u64, 0u64, i64::MAX);
    let mut consecutive = 0usize;
    let mut oom = Vec::new();
    for t in 0..s.steps {
        let mut observed: u64 = s.competing_demand_bytes.get(t).copied().unwrap_or(0);
        let mut cache: f64 = 0.0;
        for w in &s.workloads {
            observed = observed
                .saturating_add(w.working_set_bytes[t])
                .saturating_add(w.page_cache_bytes.get(t).copied().unwrap_or(0));
            cache +=
                w.page_cache_bytes.get(t).copied().unwrap_or(0) as f64 * w.cache_reclaimability;
        }
        // Reclaim is bounded per step and cannot remove more bytes than currently observed cache.
        let reclaimed = (cache * s.reclaim_rate).floor().min(u64::MAX as f64) as u64;
        let residual = observed.saturating_sub(reclaimed);
        let headroom = configured as i128 - residual as i128;
        let hb = headroom.clamp(i64::MIN as i128, i64::MAX as i128) as i64;
        let over = residual > configured;
        consecutive = if over {
            consecutive.saturating_add(1)
        } else {
            0
        };
        if consecutive >= s.hysteresis_steps {
            oom.push(t);
        }
        peak_observed = peak_observed.max(observed);
        peak_residual = peak_residual.max(residual);
        min_headroom = min_headroom.min(hb);
        trace.push(StepResult {
            step: t,
            configured_limit_bytes: configured,
            observed_demand_bytes: observed,
            reclaimed_bytes: reclaimed,
            residual_demand_bytes: residual,
            headroom_bytes: hb,
            over_limit: over,
        });
    }
    let risk_score = oom.len() as f64 / s.steps as f64;
    ResultSummary {
        valid: true,
        errors: vec![],
        configured_limits_bytes: configured,
        peak_observed_demand_bytes: peak_observed,
        peak_unreclaimed_demand_bytes: peak_residual,
        minimum_headroom_bytes: min_headroom,
        risk_score,
        oom_risk_steps: oom,
        dominant_assumptions: vec![],
        trace,
    }
}
pub fn simulate(s: &Scenario) -> ResultSummary {
    let mut out = simulate_core(s);
    if !out.valid {
        return out;
    }
    let mut sensitivities = Vec::new();
    for (i, w) in s.workloads.iter().enumerate() {
        let mut changed = s.clone();
        changed.workloads[i]
            .working_set_bytes
            .iter_mut()
            .for_each(|v| *v = v.saturating_add((*v / 10).max(1)));
        sensitivities.push(Sensitivity {
            assumption: format!("{}.working_set (+10%)", w.name),
            risk_delta: (simulate_core(&changed).risk_score - out.risk_score).max(0.0),
        });
        let mut changed = s.clone();
        changed.workloads[i].cache_reclaimability = 0.0;
        sensitivities.push(Sensitivity {
            assumption: format!("{}.cache_reclaimability (0%)", w.name),
            risk_delta: (simulate_core(&changed).risk_score - out.risk_score).max(0.0),
        });
    }
    sensitivities.sort_by(|a, b| {
        b.risk_delta
            .total_cmp(&a.risk_delta)
            .then_with(|| a.assumption.cmp(&b.assumption))
    });
    out.dominant_assumptions = sensitivities.into_iter().take(5).collect();
    out
}

pub fn synthetic_workload() -> Scenario {
    Scenario {
        workloads: vec![Workload {
            name: "inference".into(),
            memory_limit_bytes: 1_000,
            page_cache_bytes: vec![200; 8],
            working_set_bytes: vec![550, 600, 650, 700, 750, 800, 850, 900],
            cache_reclaimability: 0.9,
        }],
        competing_demand_bytes: vec![100; 8],
        steps: 8,
        reclaim_rate: 0.5,
        hysteresis_steps: 2,
        parent_limit_bytes: Some(1_200),
    }
}
pub fn policy_sweep(base: &Scenario, limits: &[u64]) -> Vec<(u64, ResultSummary)> {
    limits
        .iter()
        .map(|&limit| {
            let mut s = base.clone();
            s.parent_limit_bytes = Some(limit);
            (limit, simulate(&s))
        })
        .collect()
}
