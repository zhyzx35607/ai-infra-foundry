use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub schema_version: u32,
    pub name: String,
    pub node_count: u64,
    pub replay_count: u64,
    pub launch_overhead_us: f64,
    pub capture_cost_us: f64,
    pub instantiate_cost_us: f64,
    pub graph_launch_overhead_us: f64,
    pub update: UpdateBehavior,
    #[serde(default = "default_uncertainty")]
    pub uncertainty_fraction: f64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UpdateBehavior {
    Static,
    NodeParameters {
        mode: UpdateMode,
        updates_per_replay: u64,
        update_cost_us: f64,
    },
    TopologyChanges {
        compatible: bool,
        reason: String,
    },
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateMode {
    Invariant,
    Updateable,
    Recapture,
}
fn default_uncertainty() -> f64 {
    0.10
}

#[derive(Clone, Debug, Serialize)]
pub struct Candidate {
    pub strategy: String,
    pub feasible: bool,
    pub infeasibility_reason: Option<String>,
    pub one_time_cost_us: f64,
    pub per_replay_cost_us: f64,
    pub total_cost_us: f64,
    pub amortized_cost_us: f64,
    pub break_even_replays: Option<u64>,
    pub sensitivity_total_us: [f64; 2],
}
#[derive(Clone, Debug, Serialize)]
pub struct Recommendation {
    pub schema_version: u32,
    pub name: String,
    pub assumptions: Vec<String>,
    pub candidates: Vec<Candidate>,
    pub recommendation: String,
}
impl Workload {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err("schema_version must be 1".into());
        }
        if self.name.trim().is_empty() {
            return Err("name must not be empty".into());
        }
        if self.node_count == 0 {
            return Err("node_count must be positive".into());
        }
        for (key, x) in [
            ("launch_overhead_us", self.launch_overhead_us),
            ("capture_cost_us", self.capture_cost_us),
            ("instantiate_cost_us", self.instantiate_cost_us),
            ("graph_launch_overhead_us", self.graph_launch_overhead_us),
        ] {
            if !x.is_finite() || x < 0.0 {
                return Err(format!("{key} must be finite and nonnegative"));
            }
        }
        if !self.uncertainty_fraction.is_finite()
            || !(0.0..=1.0).contains(&self.uncertainty_fraction)
        {
            return Err("uncertainty_fraction must be between 0 and 1".into());
        }
        match &self.update {
            UpdateBehavior::NodeParameters { update_cost_us, .. }
                if !update_cost_us.is_finite() || *update_cost_us < 0.0 =>
            {
                return Err("update_cost_us must be finite and nonnegative".into())
            }
            UpdateBehavior::TopologyChanges { reason, .. } if reason.trim().is_empty() => {
                return Err("topology update reason must not be empty".into())
            }
            _ => {}
        }
        Ok(())
    }
    pub fn plan(&self) -> Result<Recommendation, String> {
        self.validate()?;
        let n = self.node_count as f64;
        let r = self.replay_count as f64;
        let eager_each = n * self.launch_overhead_us;
        let eager = candidate("eager", 0.0, eager_each, r, None, self.uncertainty_fraction);
        let mut setup = self.capture_cost_us + self.instantiate_cost_us;
        let mut graph_each = self.graph_launch_overhead_us;
        let mut reason = None;
        match &self.update {
            UpdateBehavior::Static => {}
            UpdateBehavior::NodeParameters {
                mode,
                updates_per_replay,
                update_cost_us,
            } => match mode {
                UpdateMode::Invariant if *updates_per_replay > 0 => {
                    reason = Some("parameters change but the capture is invariant".into())
                }
                UpdateMode::Updateable => {
                    graph_each += *updates_per_replay as f64 * *update_cost_us
                }
                UpdateMode::Recapture => setup += (r.max(1.0) - 1.0) * self.capture_cost_us,
                _ => {}
            },
            UpdateBehavior::TopologyChanges {
                compatible: false,
                reason: why,
            } => reason = Some(format!("topology changes are incompatible: {why}")),
            UpdateBehavior::TopologyChanges {
                compatible: true, ..
            } => {}
        }
        let denom = eager_each - graph_each;
        let be = if denom > 0.0 {
            Some((setup / denom).ceil().max(0.0) as u64)
        } else {
            None
        };
        let graph = candidate(
            "graph_replay",
            setup,
            graph_each,
            r,
            be,
            self.uncertainty_fraction,
        );
        let mut graph = graph;
        if let Some(why) = reason {
            graph.feasible = false;
            graph.infeasibility_reason = Some(why);
        }
        let recommendation = if !graph.feasible {
            "eager"
        } else if graph.total_cost_us < eager.total_cost_us {
            "graph_replay"
        } else {
            "eager"
        }
        .to_string();
        Ok(Recommendation {
            schema_version: 1, name: self.name.clone(),
            assumptions: vec!["Costs are additive; GPU execution and overlap are not simulated.".into(), "Capture and instantiation are paid once; replay count is the number of uses of this capture.".into(), "Sensitivity scales all supplied costs uniformly by uncertainty_fraction; it is a range, not a confidence interval.".into()],
            candidates: vec![eager, graph], recommendation,
        })
    }
}
fn candidate(
    name: &str,
    setup: f64,
    each: f64,
    replays: f64,
    be: Option<u64>,
    uncertainty: f64,
) -> Candidate {
    let total = setup + each * replays;
    Candidate {
        strategy: name.into(),
        feasible: true,
        infeasibility_reason: None,
        one_time_cost_us: setup,
        per_replay_cost_us: each,
        total_cost_us: total,
        amortized_cost_us: if replays == 0.0 { 0.0 } else { total / replays },
        break_even_replays: be,
        sensitivity_total_us: [total * (1.0 - uncertainty), total * (1.0 + uncertainty)],
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn workload(replays: u64) -> Workload {
        Workload {
            schema_version: 1,
            name: "case".into(),
            node_count: 4,
            replay_count: replays,
            launch_overhead_us: 5.0,
            capture_cost_us: 20.0,
            instantiate_cost_us: 10.0,
            graph_launch_overhead_us: 2.0,
            update: UpdateBehavior::Static,
            uncertainty_fraction: 0.1,
        }
    }
    #[test]
    fn analytic_break_even_and_monotonic_amortization() {
        let low = workload(10).plan().unwrap();
        let high = workload(100).plan().unwrap();
        assert_eq!(low.candidates[1].break_even_replays, Some(2));
        assert!(high.candidates[1].amortized_cost_us < low.candidates[1].amortized_cost_us);
    }
    #[test]
    fn rejects_incompatible_updates() {
        let mut w = workload(100);
        w.update = UpdateBehavior::TopologyChanges {
            compatible: false,
            reason: "addresses change".into(),
        };
        let p = w.plan().unwrap();
        assert!(!p.candidates[1].feasible);
        assert_eq!(p.recommendation, "eager");
    }
}
