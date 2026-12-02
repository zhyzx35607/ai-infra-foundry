use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_NODES: usize = 512;
pub const MAX_ELEMENTS: u64 = 1_000_000_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DType { F16, Bf16, F32, I32 }

impl DType { fn bytes(&self) -> u64 { match self { Self::F16 | Self::Bf16 => 2, Self::F32 | Self::I32 => 4 } } }

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Layout { Contiguous, Strided }

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Op { Input, Add, Mul, Gelu, Silu, ResidualAdd, LayerNorm, RmsNorm, Softmax, Scale, Mask, Matmul }

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Node { pub id: String, pub op: Op, pub shape: Vec<u64>, pub dtype: DType, pub layout: Layout, #[serde(default)] pub inputs: Vec<String>, #[serde(default)] pub fusion_boundary: bool }

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Dag { pub nodes: Vec<Node>, #[serde(default)] pub cost_model: CostModel }

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct CostModel { pub launch_us: f64, pub bandwidth_gb_s: f64, pub register_budget: u64 }
impl Default for CostModel { fn default() -> Self { Self { launch_us: 5.0, bandwidth_gb_s: 1000.0, register_budget: 256 } } }

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Candidate { pub nodes: Vec<String>, pub legal: bool, pub rule: String, pub reasons: Vec<String>, pub launch_savings: u64, pub eliminated_intermediate_bytes: u64, pub register_pressure_proxy: u64, pub estimated_latency_delta_us: f64 }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Plan { pub schema_version: u8, pub candidates: Vec<Candidate>, pub ranked_plan: Vec<String> }

impl Dag {
    pub fn validate(&self) -> Result<(), String> {
        if self.nodes.is_empty() || self.nodes.len() > MAX_NODES { return Err(format!("node count must be between 1 and {MAX_NODES}")); }
        if !self.cost_model.launch_us.is_finite() || self.cost_model.launch_us < 0.0 || !self.cost_model.bandwidth_gb_s.is_finite() || self.cost_model.bandwidth_gb_s <= 0.0 || self.cost_model.register_budget == 0 { return Err("cost model values must be finite and positive (launch may be zero)".into()); }
        let mut ids = BTreeSet::new();
        for n in &self.nodes {
            if n.id.is_empty() || !ids.insert(n.id.clone()) { return Err(format!("node ids must be nonempty and unique: {}", n.id)); }
            if n.shape.is_empty() || n.shape.contains(&0) { return Err(format!("{} shape dimensions must be positive", n.id)); }
            let count = n.shape.iter().try_fold(1u64, |a, b| a.checked_mul(*b)).ok_or_else(|| format!("{} shape overflows", n.id))?;
            if count > MAX_ELEMENTS { return Err(format!("{} exceeds the element bound", n.id)); }
            if n.op == Op::Input && !n.inputs.is_empty() { return Err(format!("input {} cannot have dependencies", n.id)); }
            if n.op != Op::Input && n.inputs.is_empty() { return Err(format!("{} requires dependencies", n.id)); }
        }
        let by_id: BTreeMap<_, _> = self.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        for (i, n) in self.nodes.iter().enumerate() {
            let mut deps = BTreeSet::new();
            for dep in &n.inputs {
                if !deps.insert(dep) { return Err(format!("{} repeats dependency {dep}", n.id)); }
                let parent = by_id.get(dep.as_str()).ok_or_else(|| format!("{} references unknown dependency {dep}", n.id))?;
                if self.nodes.iter().position(|x| x.id == parent.id).unwrap_or(usize::MAX) >= i { return Err(format!("nodes must be in topological order: {dep} before {}", n.id)); }
                if parent.shape != n.shape { return Err(format!("{} shape does not match dependency {dep}", n.id)); }
            }
            if matches!(n.op, Op::Add | Op::Mul | Op::ResidualAdd) && n.inputs.len() != 2 { return Err(format!("{} requires exactly two inputs", n.id)); }
            if matches!(n.op, Op::Gelu | Op::Silu | Op::LayerNorm | Op::RmsNorm | Op::Softmax | Op::Scale | Op::Mask) && n.inputs.len() != 1 { return Err(format!("{} requires exactly one input", n.id)); }
        }
        Ok(())
    }
}

fn elements(n: &Node) -> u64 { n.shape.iter().product() }
fn family(op: &Op) -> &'static str { match op { Op::Add | Op::Mul | Op::Gelu | Op::Silu | Op::ResidualAdd => "elementwise", Op::LayerNorm | Op::RmsNorm => "normalization", Op::Softmax | Op::Scale | Op::Mask => "attention_adjacent", _ => "unsupported" } }

pub fn plan(dag: &Dag) -> Result<Plan, String> {
    dag.validate()?;
    let mut candidates = Vec::new();
    for i in 0..dag.nodes.len() {
        let a = &dag.nodes[i];
        if family(&a.op) == "unsupported" { continue; }
        for b in dag.nodes.iter().skip(i + 1) {
            if family(&b.op) != family(&a.op) && !(family(&a.op) == "normalization" && family(&b.op) == "elementwise") { continue; }
            let connected = b.inputs.iter().any(|dep| dep == &a.id) || a.inputs.iter().any(|dep| dep == &b.id);
            if !connected { continue; }
            let mut reasons = Vec::new();
            if a.fusion_boundary || b.fusion_boundary { reasons.push("fusion boundary blocks the group".into()); }
            if a.dtype != b.dtype { reasons.push("dtype mismatch".into()); }
            if a.layout != Layout::Contiguous || b.layout != Layout::Contiguous { reasons.push("only contiguous layouts are supported".into()); }
            if b.inputs.iter().any(|dep| dep == &a.id) && dag.nodes.iter().any(|n| n.id != b.id && n.inputs.iter().any(|d| d == &a.id)) { reasons.push("producer has multiple consumers".into()); }
            let pressure = elements(a).saturating_mul(a.dtype.bytes()).saturating_mul(2) / a.shape.last().copied().unwrap_or(1).max(1);
            if pressure > dag.cost_model.register_budget { reasons.push("register-pressure proxy exceeds configured budget".into()); }
            let legal = reasons.is_empty();
            let eliminated = if legal { elements(a).saturating_mul(a.dtype.bytes()) } else { 0 };
            let savings = if legal { 1 } else { 0 };
            let transfer_us = eliminated as f64 / (dag.cost_model.bandwidth_gb_s * 1_000_000.0);
            let delta = if legal { dag.cost_model.launch_us + transfer_us } else { 0.0 };
            candidates.push(Candidate { nodes: vec![a.id.clone(), b.id.clone()], legal, rule: family(&a.op).into(), reasons, launch_savings: savings, eliminated_intermediate_bytes: eliminated, register_pressure_proxy: pressure, estimated_latency_delta_us: delta });
        }
    }
    candidates.sort_by(|a, b| b.estimated_latency_delta_us.total_cmp(&a.estimated_latency_delta_us).then_with(|| a.nodes.cmp(&b.nodes)));
    let ranked_plan = candidates.iter().filter(|c| c.legal).map(|c| c.nodes.join("+" )).collect();
    Ok(Plan { schema_version: 1, candidates, ranked_plan })
}

pub fn plan_json(input: &str) -> Result<String, String> {
    if input.len() > 1_000_000 { return Err("input exceeds 1 MiB".into()); }
    let dag: Dag = serde_json::from_str(input).map_err(|e| format!("invalid DAG JSON: {e}"))?;
    let output = plan(&dag)?;
    serde_json::to_string_pretty(&output).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixture_plan_reports_legal_and_blocked_groups_deterministically() {
        let input = include_str!("../fixtures/transformer.json");
        let first = plan_json(input).unwrap();
        assert_eq!(first, plan_json(input).unwrap());
        let plan: Plan = serde_json::from_str(&first).unwrap();
        assert!(plan.candidates.iter().any(|c| c.legal && c.nodes == ["scale", "mask"]));
        assert!(plan.candidates.iter().any(|c| !c.legal && c.nodes == ["norm", "gelu"]));
        assert_eq!(plan.ranked_plan.first().map(String::as_str), Some("scale+mask"));
    }
    #[test]
    fn rejects_non_topological_and_oversized_inputs() {
        let dag: Dag = serde_json::from_str(r#"{"nodes":[{"id":"b","op":"gelu","shape":[2],"dtype":"f16","layout":"contiguous","inputs":["a"]},{"id":"a","op":"input","shape":[2],"dtype":"f16","layout":"contiguous"}]}"#).unwrap();
        assert!(dag.validate().unwrap_err().contains("topological"));
        assert!(plan_json(&" ".repeat(1_000_001)).unwrap_err().contains("1 MiB"));
    }
}
