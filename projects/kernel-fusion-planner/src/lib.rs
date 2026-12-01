use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_OPERATORS: usize = 64;
const MAX_TENSORS: usize = 128;
const MAX_GROUP_SIZE: usize = 8;
const MAX_CANDIDATES: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataType {
    Fp32,
    Fp16,
    Bf16,
    Int8,
    Int4,
}
impl DataType {
    fn bits(self) -> u128 {
        match self {
            Self::Fp32 => 32,
            Self::Fp16 | Self::Bf16 => 16,
            Self::Int8 => 8,
            Self::Int4 => 4,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tensor {
    pub id: String,
    pub shape: Vec<u64>,
    pub dtype: DataType,
}
impl Tensor {
    pub fn bytes(&self) -> Result<u128, String> {
        let elements = self.shape.iter().try_fold(1u128, |n, d| {
            n.checked_mul(*d as u128)
                .ok_or_else(|| "tensor size overflow".to_string())
        })?;
        elements
            .checked_mul(self.dtype.bits())
            .map(|bits| bits.div_ceil(8))
            .ok_or_else(|| "tensor byte size overflow".into())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Operator {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    #[serde(default)]
    pub side_effect: bool,
    #[serde(default = "default_true")]
    pub fusible: bool,
    #[serde(default)]
    pub fusion_group: Option<String>,
    #[serde(default)]
    pub scratch_bytes: u128,
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Graph {
    pub operators: Vec<Operator>,
    pub tensors: Vec<Tensor>,
    #[serde(default)]
    pub outputs: Vec<String>,
    #[serde(default = "default_max_group")]
    pub max_group_size: usize,
}
fn default_max_group() -> usize {
    4
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostModel {
    pub launch_overhead_bytes: u128,
    #[serde(default = "default_max_scratch")]
    pub max_scratch_bytes: u128,
}
fn default_max_scratch() -> u128 {
    1 << 20
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub graph: Graph,
    pub cost_model: CostModel,
    #[serde(default)]
    pub policy: Policy,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    MinTraffic,
    MinLaunches,
    #[default]
    Balanced,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Group {
    pub operators: Vec<String>,
    pub reason: String,
    pub legal: bool,
    pub rejection: Option<String>,
    pub traffic_bytes: u128,
    pub temporary_bytes: u128,
    pub launches: usize,
    pub score: u128,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub schema_version: u32,
    pub baseline: Estimate,
    pub legal_candidates: Vec<Group>,
    pub ranked_plans: Vec<RankedPlan>,
    pub rejected_candidates: Vec<Group>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Estimate {
    pub traffic_bytes: u128,
    pub temporary_bytes: u128,
    pub launches: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RankedPlan {
    pub fused_groups: Vec<Vec<String>>,
    pub estimate: Estimate,
    pub score: u128,
}

#[derive(Debug)]
struct Indexed<'a> {
    ops: &'a [Operator],
    tensor: BTreeMap<&'a str, &'a Tensor>,
    producer: BTreeMap<&'a str, usize>,
    consumers: BTreeMap<&'a str, Vec<usize>>,
    boundaries: BTreeSet<&'a str>,
}
impl Request {
    pub fn plan(&self) -> Result<Plan, String> {
        let ix = self.validate()?;
        let baseline = estimate(&ix, &[], &self.cost_model)?;
        let mut candidates = enumerate_candidates(&ix, self.graph.max_group_size)?;
        let mut legal = Vec::new();
        let mut rejected = Vec::new();
        for ids in candidates.drain(..) {
            let (reason, rejection) = legality(&ix, &ids, &self.cost_model);
            let group = group_report(&ix, ids, reason, rejection, &self.cost_model, &self.policy)?;
            if group.legal {
                legal.push(group);
            } else {
                rejected.push(group);
            }
        }
        rejected.sort_by(|a, b| a.operators.cmp(&b.operators));
        legal.sort_by(|a, b| a.score.cmp(&b.score).then(a.operators.cmp(&b.operators)));
        let mut plans = vec![RankedPlan {
            fused_groups: Vec::new(),
            estimate: baseline.clone(),
            score: score(&baseline, &self.policy, &self.cost_model)?,
        }];
        // Select only disjoint, non-overlapping candidate groups. Exact enumeration is bounded
        // by the graph and candidate caps, with greedy stable ranking for practical decisions.
        let mut chosen = Vec::new();
        let mut used = BTreeSet::new();
        for candidate in &legal {
            if candidate.operators.iter().all(|id| !used.contains(id)) {
                for id in &candidate.operators {
                    used.insert(id.clone());
                }
                chosen.push(candidate.operators.clone());
                let est = estimate(&ix, &chosen, &self.cost_model)?;
                plans.push(RankedPlan {
                    fused_groups: chosen.clone(),
                    score: score(&est, &self.policy, &self.cost_model)?,
                    estimate: est,
                });
            }
        }
        plans.sort_by(|a, b| {
            a.score
                .cmp(&b.score)
                .then(a.fused_groups.cmp(&b.fused_groups))
        });
        plans.dedup_by(|a, b| a.fused_groups == b.fused_groups);
        Ok(Plan {
            schema_version: 1,
            baseline,
            legal_candidates: legal,
            ranked_plans: plans,
            rejected_candidates: rejected,
        })
    }

    fn validate(&self) -> Result<Indexed<'_>, String> {
        let g = &self.graph;
        if g.operators.is_empty() || g.operators.len() > MAX_OPERATORS {
            return Err(format!("graph must contain 1..={MAX_OPERATORS} operators"));
        }
        if g.tensors.len() > MAX_TENSORS {
            return Err(format!("graph may contain at most {MAX_TENSORS} tensors"));
        }
        if g.max_group_size < 2 || g.max_group_size > MAX_GROUP_SIZE {
            return Err(format!("max_group_size must be 2..={MAX_GROUP_SIZE}"));
        }
        if self.cost_model.launch_overhead_bytes == 0 {
            return Err("launch_overhead_bytes must be positive".into());
        }
        let mut tensor = BTreeMap::new();
        for t in &g.tensors {
            if t.id.is_empty()
                || t.shape.is_empty()
                || t.shape.contains(&0)
                || tensor.insert(t.id.as_str(), t).is_some()
            {
                return Err(
                    "tensor ids must be unique and shapes must be non-empty and positive".into(),
                );
            }
            t.bytes()?;
        }
        let mut opids = BTreeMap::new();
        let mut producer = BTreeMap::new();
        let mut consumers: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (i, op) in g.operators.iter().enumerate() {
            if op.id.is_empty()
                || op.kind.is_empty()
                || opids.insert(op.id.as_str(), i).is_some()
                || op.outputs.is_empty()
            {
                return Err(
                    "operator ids and kinds must be non-empty and operator ids unique".into(),
                );
            }
            if op
                .fusion_group
                .as_ref()
                .is_some_and(|s| s.trim().is_empty())
            {
                return Err("fusion_group must be non-empty when present".into());
            }
            for id in &op.inputs {
                if !tensor.contains_key(id.as_str()) {
                    return Err(format!(
                        "operator {} references unknown input tensor {id}",
                        op.id
                    ));
                }
                consumers.entry(id).or_default().push(i);
            }
            for id in &op.outputs {
                if !tensor.contains_key(id.as_str()) || producer.insert(id.as_str(), i).is_some() {
                    return Err(format!("unknown or multiply-produced tensor {id}"));
                }
            }
        }
        for (i, op) in g.operators.iter().enumerate() {
            for input in &op.inputs {
                if let Some(&p) = producer.get(input.as_str()) {
                    if p >= i {
                        return Err(format!(
                            "operators are not in topological order at {}",
                            op.id
                        ));
                    }
                }
            }
        }
        let boundaries: BTreeSet<&str> = g.outputs.iter().map(String::as_str).collect();
        for id in &boundaries {
            if !tensor.contains_key(id) {
                return Err(format!("unknown graph output {id}"));
            }
        }
        Ok(Indexed {
            ops: &g.operators,
            tensor,
            producer,
            consumers,
            boundaries,
        })
    }
}

fn enumerate_candidates(ix: &Indexed<'_>, max_size: usize) -> Result<Vec<Vec<usize>>, String> {
    let mut all = Vec::new();
    for start in 0..ix.ops.len() {
        let mut group = vec![start];
        extend(ix, max_size, &mut group, &mut all)?;
    }
    Ok(all)
}
fn extend(
    ix: &Indexed<'_>,
    max: usize,
    group: &mut Vec<usize>,
    out: &mut Vec<Vec<usize>>,
) -> Result<(), String> {
    if group.len() >= max {
        return Ok(());
    }
    let members: BTreeSet<usize> = group.iter().copied().collect();
    let mut next = BTreeSet::new();
    for &op in group.iter() {
        for output in &ix.ops[op].outputs {
            if let Some(consumers) = ix.consumers.get(output.as_str()) {
                for &c in consumers {
                    if !members.contains(&c) && ix.ops[c].fusible {
                        next.insert(c);
                    }
                }
            }
        }
    }
    for c in next {
        group.push(c);
        let mut sorted = group.clone();
        sorted.sort_unstable();
        if sorted.windows(2).all(|w| w[0] != w[1]) {
            if out.iter().all(|x| x != &sorted) {
                out.push(sorted);
                if out.len() > MAX_CANDIDATES {
                    return Err(format!("candidate limit {MAX_CANDIDATES} exceeded"));
                }
            }
            extend(ix, max, group, out)?;
        }
        group.pop();
    }
    Ok(())
}
fn legality(ix: &Indexed<'_>, ids: &[usize], cost: &CostModel) -> (&'static str, Option<String>) {
    let set: BTreeSet<usize> = ids.iter().copied().collect();
    if ids.len() < 2 {
        return ("", Some("fusion requires at least two operators".into()));
    }
    if ids.iter().any(|&i| ix.ops[i].side_effect) {
        return ("", Some("side-effecting operators cannot be fused".into()));
    }
    if ids.iter().any(|&i| !ix.ops[i].fusible) {
        return ("", Some("operator is marked non-fusible".into()));
    }
    let groups: BTreeSet<&str> = ids
        .iter()
        .filter_map(|&i| ix.ops[i].fusion_group.as_deref())
        .collect();
    if groups.len() > 1 {
        return (
            "",
            Some("operators have incompatible fusion_group constraints".into()),
        );
    }
    let mut edge = false;
    for &i in ids {
        for output in &ix.ops[i].outputs {
            if let Some(consumers) = ix.consumers.get(output.as_str()) {
                let inside = consumers.iter().filter(|c| set.contains(c)).count();
                let outside = consumers.len() > inside;
                if inside > 0 {
                    edge = true;
                    if outside {
                        return ("", Some(format!("intermediate tensor {output} has consumers outside the fusion group")));
                    }
                }
            }
            if ix.boundaries.contains(output.as_str())
                && ids
                    .iter()
                    .any(|j| j != &i && ix.ops[*j].inputs.contains(output))
            {
                return (
                    "",
                    Some(format!("tensor {output} crosses a graph output boundary")),
                );
            }
        }
    }
    if !edge {
        return (
            "",
            Some("operators are not connected by an intermediate tensor".into()),
        );
    }
    let scratch = ids.iter().try_fold(0u128, |total, &i| {
        total.checked_add(ix.ops[i].scratch_bytes)
    });
    if scratch.is_none_or(|bytes| bytes > cost.max_scratch_bytes) {
        return (
            "",
            Some("fusion scratch storage exceeds cost-model limit".into()),
        );
    }
    (
        "connected operators preserve all dependencies and remain within graph boundaries",
        None,
    )
}
fn estimate(
    ix: &Indexed<'_>,
    groups: &[Vec<String>],
    _cost: &CostModel,
) -> Result<Estimate, String> {
    let mut group_for = BTreeMap::new();
    for (gi, group) in groups.iter().enumerate() {
        for id in group {
            group_for.insert(id.as_str(), gi);
        }
    }
    let mut traffic = 0u128;
    let mut launches = 0usize;
    let mut temp = 0u128;
    for (i, op) in ix.ops.iter().enumerate() {
        let fused = group_for.contains_key(op.id.as_str());
        if fused {
            if op.scratch_bytes > 0 {
                temp = temp
                    .checked_add(op.scratch_bytes)
                    .ok_or("temporary storage overflow")?;
            }
        } else {
            launches += 1;
        }
        let fused_group = group_for.get(op.id.as_str()).copied();
        for input in &op.inputs {
            let internal = ix.producer.get(input.as_str()).is_some_and(|p| {
                fused_group.is_some()
                    && group_for.get(ix.ops[*p].id.as_str()) == fused_group.as_ref()
            });
            if !internal {
                traffic = traffic
                    .checked_add(ix.tensor[input.as_str()].bytes()?)
                    .ok_or("traffic overflow")?;
            }
        }
        for output in &op.outputs {
            let internal = ix.consumers.get(output.as_str()).is_some_and(|cs| {
                !cs.is_empty()
                    && cs.iter().all(|c| {
                        fused_group.is_some()
                            && group_for.get(ix.ops[*c].id.as_str()) == fused_group.as_ref()
                    })
            });
            if !internal {
                traffic = traffic
                    .checked_add(ix.tensor[output.as_str()].bytes()?)
                    .ok_or("traffic overflow")?;
            }
        }
        let _ = i;
    }
    // Each fused group is one launch. Launch overhead is included in byte-equivalent score only.
    launches += groups.len();
    Ok(Estimate {
        traffic_bytes: traffic,
        temporary_bytes: temp,
        launches,
    })
}
fn group_report(
    ix: &Indexed<'_>,
    ids: Vec<usize>,
    reason: &'static str,
    rejection: Option<String>,
    cost: &CostModel,
    policy: &Policy,
) -> Result<Group, String> {
    let names: Vec<String> = ids.iter().map(|&i| ix.ops[i].id.clone()).collect();
    let legal = rejection.is_none();
    let estimate = if legal {
        estimate(ix, std::slice::from_ref(&names), cost)?
    } else {
        estimate(ix, &[], cost)?
    };
    let score = score(&estimate, policy, cost)?;
    Ok(Group {
        operators: names,
        reason: if legal { reason.into() } else { String::new() },
        legal,
        rejection,
        traffic_bytes: estimate.traffic_bytes,
        temporary_bytes: estimate.temporary_bytes,
        launches: estimate.launches,
        score,
    })
}
fn score(e: &Estimate, p: &Policy, c: &CostModel) -> Result<u128, String> {
    match p {
        Policy::MinTraffic => Ok(e.traffic_bytes),
        Policy::MinLaunches => (e.launches as u128)
            .checked_mul(c.launch_overhead_bytes)
            .ok_or_else(|| "score overflow".into()),
        Policy::Balanced => e
            .traffic_bytes
            .checked_add(
                (e.launches as u128)
                    .checked_mul(c.launch_overhead_bytes)
                    .ok_or("score overflow")?,
            )
            .and_then(|v| v.checked_add(e.temporary_bytes))
            .ok_or_else(|| "score overflow".into()),
    }
}

/// Plans the same graph under each scoring policy in stable order.
pub fn compare_policies(request: &Request) -> Result<BTreeMap<String, Plan>, String> {
    let mut output = BTreeMap::new();
    for (name, policy) in [
        ("balanced", Policy::Balanced),
        ("min_launches", Policy::MinLaunches),
        ("min_traffic", Policy::MinTraffic),
    ] {
        let mut variant = request.clone();
        variant.policy = policy;
        output.insert(name.to_string(), variant.plan()?);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request() -> Request {
        Request {
            graph: Graph {
                operators: vec![
                    Operator {
                        id: "a".into(),
                        kind: "mul".into(),
                        inputs: vec!["x".into()],
                        outputs: vec!["m".into()],
                        side_effect: false,
                        fusible: true,
                        fusion_group: None,
                        scratch_bytes: 0,
                    },
                    Operator {
                        id: "b".into(),
                        kind: "relu".into(),
                        inputs: vec!["m".into()],
                        outputs: vec!["y".into()],
                        side_effect: false,
                        fusible: true,
                        fusion_group: None,
                        scratch_bytes: 0,
                    },
                ],
                tensors: vec![t("x"), t("m"), t("y")],
                outputs: vec!["y".into()],
                max_group_size: 4,
            },
            cost_model: CostModel {
                launch_overhead_bytes: 100,
                max_scratch_bytes: 1024,
            },
            policy: Policy::Balanced,
        }
    }
    fn t(id: &str) -> Tensor {
        Tensor {
            id: id.into(),
            shape: vec![4],
            dtype: DataType::Fp32,
        }
    }
    #[test]
    fn int4_storage_rounds_packed_elements_up_to_bytes() {
        assert_eq!(
            Tensor {
                id: "odd".into(),
                shape: vec![3],
                dtype: DataType::Int4
            }
            .bytes()
            .unwrap(),
            2
        );
        assert_eq!(
            Tensor {
                id: "even".into(),
                shape: vec![4],
                dtype: DataType::Int4
            }
            .bytes()
            .unwrap(),
            2
        );
    }

    #[test]
    fn hand_counted_traffic_and_launch_savings_are_reported() {
        let plan = request().plan().unwrap();
        assert_eq!(
            plan.baseline,
            Estimate {
                traffic_bytes: 64,
                temporary_bytes: 0,
                launches: 2
            }
        );
        let fused = plan
            .ranked_plans
            .iter()
            .find(|p| p.fused_groups == vec![vec!["a".to_string(), "b".to_string()]])
            .unwrap();
        assert_eq!(
            fused.estimate,
            Estimate {
                traffic_bytes: 32,
                temporary_bytes: 0,
                launches: 1
            }
        );
        assert_eq!(fused.score, 132);
        assert_eq!(
            plan.ranked_plans[0].fused_groups,
            vec![vec!["a".to_string(), "b".to_string()]]
        );
    }
    #[test]
    fn multi_consumer_is_allowed_inside_group_and_rejected_outside() {
        let mut r = request();
        r.graph.operators.push(Operator {
            id: "c".into(),
            kind: "add".into(),
            inputs: vec!["m".into()],
            outputs: vec!["z".into()],
            side_effect: false,
            fusible: true,
            fusion_group: None,
            scratch_bytes: 0,
        });
        r.graph.tensors.push(t("z"));
        r.graph.outputs = vec!["y".into(), "z".into()];
        let p = r.plan().unwrap();
        assert!(p.ranked_plans.iter().any(|p| p
            .fused_groups
            .iter()
            .any(|g| g == &vec!["a".to_string(), "b".to_string(), "c".to_string()])));
        assert!(p
            .rejected_candidates
            .iter()
            .any(|g| g.operators == vec!["a", "b"]
                && g.rejection.as_deref().unwrap().contains("outside")));
    }
    #[test]
    fn side_effect_and_graph_boundary_rejections_are_explained() {
        let mut r = request();
        r.graph.operators[1].side_effect = true;
        let p = r.plan().unwrap();
        assert!(p
            .rejected_candidates
            .iter()
            .any(|g| g.rejection.as_deref() == Some("side-effecting operators cannot be fused")));
        let mut r = request();
        r.graph.outputs = vec!["m".into(), "y".into()];
        let p = r.plan().unwrap();
        assert!(p.rejected_candidates.iter().any(|g| g
            .rejection
            .as_deref()
            .unwrap()
            .contains("graph output boundary")));
    }
    #[test]
    fn fusion_group_constraints_and_determinism() {
        let mut r = request();
        r.graph.operators[0].fusion_group = Some("one".into());
        r.graph.operators[1].fusion_group = Some("two".into());
        let p = r.plan().unwrap();
        assert!(p.rejected_candidates.iter().any(|g| g
            .rejection
            .as_deref()
            .unwrap()
            .contains("incompatible fusion_group")));
        let a = serde_json::to_string(&request().plan().unwrap()).unwrap();
        let b = serde_json::to_string(&request().plan().unwrap()).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn fixed_branched_sweep_has_stable_policy_rankings_and_counts() {
        let source = include_str!("../examples/branched.json");
        let mut request: Request = serde_json::from_str(source).unwrap();
        let expected = [10, 100, 1_000].map(|launch_overhead_bytes| {
            request.cost_model.launch_overhead_bytes = launch_overhead_bytes;
            compare_policies(&request).unwrap()
        });
        let repeated = [10, 100, 1_000].map(|launch_overhead_bytes| {
            request.cost_model.launch_overhead_bytes = launch_overhead_bytes;
            compare_policies(&request).unwrap()
        });
        assert_eq!(expected, repeated);
        for plans in expected {
            let fused = plans["balanced"]
                .ranked_plans
                .iter()
                .find(|p| !p.fused_groups.is_empty())
                .unwrap();
            assert_eq!(
                fused.fused_groups,
                vec![vec!["scale", "activate", "project"]]
            );
            assert_eq!(
                fused.estimate,
                Estimate {
                    traffic_bytes: 48,
                    temporary_bytes: 0,
                    launches: 1
                }
            );
            assert_eq!(
                plans["min_traffic"].ranked_plans[0].estimate.traffic_bytes,
                48
            );
            assert_eq!(plans["min_launches"].ranked_plans[0].estimate.launches, 1);
        }
    }
}
