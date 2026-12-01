use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Input {
    pub workloads: Vec<Workload>,
    pub devices: Vec<Device>,
    #[serde(default)]
    pub constraints: Constraints,
    #[serde(default)]
    pub search: SearchConfig,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workload {
    pub id: String,
    /// Required device memory, expressed in MiB and normalized to bytes.
    pub memory_mib: u64,
    /// Required inference throughput, expressed in requests per second.
    pub throughput_rps: u64,
    #[serde(default)]
    pub required_capabilities: BTreeSet<String>,
    #[serde(default)]
    pub preferred_device: Option<String>,
    /// Maximum tolerated end-to-end latency, in milliseconds.
    pub deadline_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    /// Usable device memory, expressed in MiB and normalized to bytes.
    pub memory_mib: u64,
    /// Available inference throughput, expressed in requests per second.
    pub capacity_rps: u64,
    /// Estimated workload latency on this device, in milliseconds.
    pub latency_ms: u64,
    #[serde(default)]
    pub capabilities: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Constraints {
    /// Pairs of workloads that must be assigned to the same device.
    #[serde(default)]
    pub colocate: Vec<[String; 2]>,
    /// Pairs of workloads that must be assigned to different devices.
    #[serde(default)]
    pub separate: Vec<[String; 2]>,
    /// Transfer cost charged when a workload is placed away from its preferred device.
    #[serde(default)]
    pub transfer_penalty: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchConfig {
    #[serde(default = "default_max_nodes")]
    pub max_nodes: u64,
}
impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            max_nodes: default_max_nodes(),
        }
    }
}
fn default_max_nodes() -> u64 {
    100_000
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Assignment {
    pub workload_id: String,
    pub device_id: String,
    pub explanation: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Plan {
    pub assignments: Vec<Assignment>,
    pub device_totals: BTreeMap<String, ResourceTotal>,
    pub utilization: f64,
    pub transfer_penalty: u64,
    pub minimum_deadline_slack_ms: u64,
    pub score: f64,
    pub visited_nodes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResourceTotal {
    pub memory_bytes: u64,
    pub throughput_rps: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Infeasibility {
    Validation {
        message: String,
    },
    NoFeasiblePlacement {
        workload_id: Option<String>,
        reasons: Vec<String>,
    },
    SearchLimit {
        max_nodes: u64,
        visited_nodes: u64,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SolveResult {
    Feasible {
        plan: Plan,
    },
    SearchLimited {
        best_plan: Option<Plan>,
        max_nodes: u64,
        visited_nodes: u64,
    },
    Infeasible {
        certificate: Infeasibility,
    },
}

const MIB: u64 = 1024 * 1024;

#[derive(Clone)]
struct Candidate {
    device: usize,
    memory: u64,
    throughput: u64,
    slack: u64,
    transfer: u64,
}

pub fn solve(input: &Input) -> SolveResult {
    if let Err(message) = validate(input) {
        return SolveResult::Infeasible {
            certificate: Infeasibility::Validation { message },
        };
    }
    if input.search.max_nodes == 0 {
        return SolveResult::Infeasible {
            certificate: Infeasibility::SearchLimit {
                max_nodes: 0,
                visited_nodes: 0,
            },
        };
    }

    let mut workloads: Vec<usize> = (0..input.workloads.len()).collect();
    let candidates: Vec<Vec<Candidate>> = input
        .workloads
        .iter()
        .map(|w| {
            input
                .devices
                .iter()
                .enumerate()
                .filter_map(|(di, d)| {
                    let mem = w.memory_mib.checked_mul(MIB)?;
                    let cap = d.memory_mib.checked_mul(MIB)?;
                    if mem > cap
                        || w.throughput_rps > d.capacity_rps
                        || d.latency_ms > w.deadline_ms
                        || !w.required_capabilities.is_subset(&d.capabilities)
                    {
                        return None;
                    }
                    Some(Candidate {
                        device: di,
                        memory: mem,
                        throughput: w.throughput_rps,
                        slack: w.deadline_ms - d.latency_ms,
                        transfer: u64::from(
                            w.preferred_device.as_ref().is_some_and(|p| p != &d.id),
                        ) * input.constraints.transfer_penalty,
                    })
                })
                .collect()
        })
        .collect();
    for (wi, choices) in candidates.iter().enumerate() {
        if choices.is_empty() {
            let w = &input.workloads[wi];
            let mut reasons = Vec::new();
            if !input.devices.iter().any(|d| w.memory_mib <= d.memory_mib) {
                reasons.push("memory requirement exceeds every device".into());
            }
            if !input
                .devices
                .iter()
                .any(|d| w.throughput_rps <= d.capacity_rps)
            {
                reasons.push("throughput requirement exceeds every device".into());
            }
            if !input.devices.iter().any(|d| d.latency_ms <= w.deadline_ms) {
                reasons.push("deadline is tighter than every device latency".into());
            }
            if !input
                .devices
                .iter()
                .any(|d| w.required_capabilities.is_subset(&d.capabilities))
            {
                reasons.push("no device provides all required capabilities".into());
            }
            return SolveResult::Infeasible {
                certificate: Infeasibility::NoFeasiblePlacement {
                    workload_id: Some(w.id.clone()),
                    reasons,
                },
            };
        }
    }
    workloads.sort_by_key(|&wi| {
        (
            candidates[wi].len(),
            std::cmp::Reverse(input.workloads[wi].throughput_rps),
            input.workloads[wi].id.clone(),
        )
    });

    let mut state = Search {
        input,
        workloads: &workloads,
        candidates: &candidates,
        used_mem: vec![0; input.devices.len()],
        used_rps: vec![0; input.devices.len()],
        assignment: vec![None; input.workloads.len()],
        nodes: 0,
        best: None,
        exhausted: false,
    };
    state.visit(0);
    if state.exhausted {
        SolveResult::SearchLimited {
            best_plan: state.best.map(|plan| plan.with_nodes(state.nodes)),
            max_nodes: input.search.max_nodes,
            visited_nodes: state.nodes,
        }
    } else if let Some(plan) = state.best {
        SolveResult::Feasible {
            plan: plan.with_nodes(state.nodes),
        }
    } else {
        SolveResult::Infeasible {
            certificate: Infeasibility::NoFeasiblePlacement {
                workload_id: None,
                reasons: vec!["individual device checks pass, but aggregate resources or affinity constraints prevent a complete assignment".into()],
            },
        }
    }
}

impl Plan {
    fn with_nodes(mut self, nodes: u64) -> Self {
        self.visited_nodes = nodes;
        self
    }
}

struct Search<'a> {
    input: &'a Input,
    workloads: &'a [usize],
    candidates: &'a [Vec<Candidate>],
    used_mem: Vec<u64>,
    used_rps: Vec<u64>,
    assignment: Vec<Option<usize>>,
    nodes: u64,
    best: Option<Plan>,
    exhausted: bool,
}

impl Search<'_> {
    fn visit(&mut self, depth: usize) {
        if self.nodes >= self.input.search.max_nodes {
            self.exhausted = true;
            return;
        }
        self.nodes += 1;
        if depth == self.workloads.len() {
            let plan = self.build_plan();
            if self.best.as_ref().is_none_or(|best| {
                plan.score < best.score
                    || (plan.score == best.score && assignment_key(&plan) < assignment_key(best))
            }) {
                self.best = Some(plan);
            }
            return;
        }
        let wi = self.workloads[depth];
        for c in &self.candidates[wi] {
            let di = c.device;
            let d = &self.input.devices[di];
            if self.used_mem[di]
                .checked_add(c.memory)
                .is_none_or(|x| x > d.memory_mib.saturating_mul(MIB))
                || self.used_rps[di]
                    .checked_add(c.throughput)
                    .is_none_or(|x| x > d.capacity_rps)
                || !self.affinity_allows(wi, di)
            {
                continue;
            }
            self.used_mem[di] += c.memory;
            self.used_rps[di] += c.throughput;
            self.assignment[wi] = Some(di);
            self.visit(depth + 1);
            self.assignment[wi] = None;
            self.used_mem[di] -= c.memory;
            self.used_rps[di] -= c.throughput;
            if self.nodes >= self.input.search.max_nodes {
                self.exhausted = true;
                break;
            }
        }
    }

    fn affinity_allows(&self, wi: usize, di: usize) -> bool {
        let id = &self.input.workloads[wi].id;
        for pair in &self.input.constraints.colocate {
            let other = if &pair[0] == id {
                Some(&pair[1])
            } else if &pair[1] == id {
                Some(&pair[0])
            } else {
                None
            };
            if let Some(other) = other {
                if let Some(oi) = self.input.workloads.iter().position(|w| &w.id == other) {
                    if self.assignment[oi].is_some_and(|assigned| assigned != di) {
                        return false;
                    }
                }
            }
        }
        for pair in &self.input.constraints.separate {
            let other = if &pair[0] == id {
                Some(&pair[1])
            } else if &pair[1] == id {
                Some(&pair[0])
            } else {
                None
            };
            if let Some(other) = other {
                if let Some(oi) = self.input.workloads.iter().position(|w| &w.id == other) {
                    if self.assignment[oi].is_some_and(|assigned| assigned == di) {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn build_plan(&self) -> Plan {
        let mut totals = BTreeMap::new();
        let mut assignments = Vec::new();
        let mut penalty = 0u64;
        let mut slack = u64::MAX;
        let mut utilization_sum = 0.0;
        let mut used_devices = 0usize;
        for (di, d) in self.input.devices.iter().enumerate() {
            totals.insert(
                d.id.clone(),
                ResourceTotal {
                    memory_bytes: self.used_mem[di],
                    throughput_rps: self.used_rps[di],
                },
            );
            if self.used_mem[di] > 0 || self.used_rps[di] > 0 {
                used_devices += 1;
                let mem_capacity = d.memory_mib.saturating_mul(MIB);
                let mem_ratio = ratio(self.used_mem[di], mem_capacity);
                let throughput_ratio = ratio(self.used_rps[di], d.capacity_rps);
                utilization_sum += mem_ratio.max(throughput_ratio);
            }
        }
        for (wi, workload) in self.input.workloads.iter().enumerate() {
            let di = self.assignment[wi].expect("complete assignment");
            let c = self.candidates[wi]
                .iter()
                .find(|candidate| candidate.device == di)
                .expect("candidate");
            penalty += c.transfer;
            slack = slack.min(c.slack);
            let mut why = vec![
                format!(
                    "fits memory and throughput capacity on {}",
                    self.input.devices[di].id
                ),
                format!("deadline slack is {} ms", c.slack),
            ];
            if c.transfer > 0 {
                why.push(format!(
                    "preferred-device transfer penalty {} applied",
                    c.transfer
                ));
            }
            assignments.push(Assignment {
                workload_id: workload.id.clone(),
                device_id: self.input.devices[di].id.clone(),
                explanation: why.join("; "),
            });
        }
        assignments.sort_by(|a, b| a.workload_id.cmp(&b.workload_id));
        let utilization = if used_devices == 0 {
            0.0
        } else {
            utilization_sum / used_devices as f64
        };
        let slack_component = if slack == u64::MAX {
            0.0
        } else {
            1.0 / (slack as f64 + 1.0)
        };
        let score =
            (used_devices as f64) * 1000.0 + utilization * 10.0 + penalty as f64 + slack_component;
        Plan {
            assignments,
            device_totals: totals,
            utilization,
            transfer_penalty: penalty,
            minimum_deadline_slack_ms: if slack == u64::MAX { 0 } else { slack },
            score,
            visited_nodes: self.nodes,
        }
    }
}

fn ratio(used: u64, capacity: u64) -> f64 {
    if capacity == 0 {
        0.0
    } else {
        used as f64 / capacity as f64
    }
}

fn assignment_key(plan: &Plan) -> Vec<(&str, &str)> {
    plan.assignments
        .iter()
        .map(|a| (a.workload_id.as_str(), a.device_id.as_str()))
        .collect()
}

fn validate(input: &Input) -> Result<(), String> {
    if input.workloads.is_empty() {
        return Err("at least one workload is required".into());
    }
    if input.devices.is_empty() {
        return Err("at least one device is required".into());
    }
    let mut workloads = BTreeSet::new();
    for w in &input.workloads {
        if w.id.trim().is_empty() || !workloads.insert(w.id.as_str()) {
            return Err(format!(
                "workload IDs must be non-empty and unique, invalid ID {:?}",
                w.id
            ));
        }
        if w.memory_mib == 0 || w.throughput_rps == 0 || w.deadline_ms == 0 {
            return Err(format!(
                "workload {} resource requirements and deadline must be positive",
                w.id
            ));
        }
        if w.memory_mib.checked_mul(MIB).is_none() {
            return Err(format!(
                "workload {} memory overflows byte normalization",
                w.id
            ));
        }
        if let Some(preferred) = &w.preferred_device {
            if !input.devices.iter().any(|d| &d.id == preferred) {
                return Err(format!(
                    "workload {} references unknown preferred device {}",
                    w.id, preferred
                ));
            }
        }
    }
    let mut devices = BTreeSet::new();
    for d in &input.devices {
        if d.id.trim().is_empty() || !devices.insert(d.id.as_str()) {
            return Err(format!(
                "device IDs must be non-empty and unique, invalid ID {:?}",
                d.id
            ));
        }
        if d.memory_mib == 0 || d.capacity_rps == 0 {
            return Err(format!(
                "device {} memory and capacity must be positive",
                d.id
            ));
        }
        if d.memory_mib.checked_mul(MIB).is_none() {
            return Err(format!(
                "device {} memory overflows byte normalization",
                d.id
            ));
        }
    }
    for (kind, pairs) in [
        ("colocate", &input.constraints.colocate),
        ("separate", &input.constraints.separate),
    ] {
        for pair in pairs {
            if pair[0] == pair[1]
                || !workloads.contains(pair[0].as_str())
                || !workloads.contains(pair[1].as_str())
            {
                return Err(format!(
                    "{} constraint must reference two distinct known workload IDs",
                    kind
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Input {
        serde_json::from_str(r#"{"workloads":[{"id":"a","memory_mib":4,"throughput_rps":2,"required_capabilities":["fp16"],"preferred_device":"gpu-a","deadline_ms":20},{"id":"b","memory_mib":4,"throughput_rps":3,"deadline_ms":40}],"devices":[{"id":"gpu-a","memory_mib":8,"capacity_rps":5,"latency_ms":10,"capabilities":["fp16"]},{"id":"cpu","memory_mib":8,"capacity_rps":5,"latency_ms":30}],"constraints":{"transfer_penalty":5}}"#).unwrap()
    }

    #[test]
    fn deterministic_feasible_plan_and_recomputed_totals() {
        let input = fixture();
        let SolveResult::Feasible { plan } = solve(&input) else {
            panic!("expected feasible plan")
        };
        let SolveResult::Feasible { plan: plan_again } = solve(&input) else {
            unreachable!()
        };
        assert_eq!(plan, plan_again);
        let mut recomputed = BTreeMap::<String, ResourceTotal>::new();
        for assignment in &plan.assignments {
            let workload = input
                .workloads
                .iter()
                .find(|w| w.id == assignment.workload_id)
                .unwrap();
            let total = recomputed
                .entry(assignment.device_id.clone())
                .or_insert(ResourceTotal {
                    memory_bytes: 0,
                    throughput_rps: 0,
                });
            total.memory_bytes += workload.memory_mib * MIB;
            total.throughput_rps += workload.throughput_rps;
        }
        for (id, total) in recomputed {
            assert_eq!(plan.device_totals[&id], total);
        }
        assert!(plan.assignments.iter().all(|a| a.device_id == "gpu-a"));
    }

    #[test]
    fn reports_infeasible_and_search_limit() {
        let mut input = fixture();
        input.workloads[0]
            .required_capabilities
            .insert("missing".into());
        assert!(matches!(
            solve(&input),
            SolveResult::Infeasible {
                certificate: Infeasibility::NoFeasiblePlacement { .. }
            }
        ));
        let mut limited = fixture();
        limited.search.max_nodes = 1;
        assert!(matches!(solve(&limited), SolveResult::SearchLimited { .. }));
    }
}
