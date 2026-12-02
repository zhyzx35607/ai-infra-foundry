use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_OPERATORS: usize = 256;
pub const MAX_TENSOR_ELEMENTS: u64 = 1_000_000_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Tensor {
    pub id: String,
    pub shape: Vec<u64>,
    pub dtype_bytes: u8,
    pub layout: Layout,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Layout {
    Contiguous { order: Vec<usize> },
    Strided { strides: Vec<u64> },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "params", rename_all = "snake_case")]
pub enum OperatorKind {
    Pointwise,
    Reduction { axes: Vec<usize>, keep_dims: bool },
    Copy,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SideEffect {
    #[default]
    None,
    AtomicWrite,
    HostVisible,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Operator {
    pub id: String,
    pub kind: OperatorKind,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    #[serde(default)]
    pub side_effect: SideEffect,
    #[serde(default)]
    pub synchronization_barrier: bool,
    #[serde(default = "one")]
    pub live_values_per_element: u32,
}

fn one() -> u32 { 1 }

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Workload {
    pub schema_version: u32,
    pub tensors: Vec<Tensor>,
    pub operators: Vec<Operator>,
    #[serde(default)]
    pub aliasing: Vec<[String; 2]>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Cost {
    pub unfused_global_bytes: u64,
    pub fused_global_bytes: u64,
    pub intermediate_materialization_bytes: u64,
    pub launches_before: usize,
    pub launches_after: usize,
    pub launch_reduction: usize,
    pub estimated_live_values_per_element: u64,
    pub register_pressure_risk: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Candidate {
    pub operators: Vec<String>,
    pub legal: bool,
    pub rejection_reasons: Vec<String>,
    pub cost: Cost,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub schema_version: u32,
    pub candidates: Vec<Candidate>,
}

fn elements(shape: &[u64]) -> Result<u64, String> {
    if shape.is_empty() || shape.contains(&0) { return Err("tensor shapes must have positive rank and dimensions".into()); }
    let count = shape.iter().try_fold(1_u64, |n, &dim| n.checked_mul(dim)).ok_or("tensor element count overflows")?;
    if count > MAX_TENSOR_ELEMENTS { return Err(format!("tensor exceeds {MAX_TENSOR_ELEMENTS} element limit")); }
    Ok(count)
}

fn layout_valid(layout: &Layout, rank: usize) -> bool {
    match layout {
        Layout::Contiguous { order } => {
            order.len() == rank && order.iter().copied().collect::<BTreeSet<_>>().len() == rank && order.iter().all(|&axis| axis < rank)
        }
        Layout::Strided { strides } => strides.len() == rank && strides.iter().all(|&stride| stride > 0),
    }
}

fn broadcastable(input: &[u64], output: &[u64]) -> bool {
    if input.len() > output.len() { return false; }
    input.iter().rev().zip(output.iter().rev()).all(|(&a, &b)| a == b || a == 1)
}

pub fn analyze(workload: &Workload) -> Result<Report, String> {
    if workload.schema_version != 1 { return Err(format!("unsupported schema_version {}", workload.schema_version)); }
    if workload.operators.is_empty() || workload.operators.len() > MAX_OPERATORS { return Err(format!("operator count must be in 1..={MAX_OPERATORS}")); }
    let mut tensors = BTreeMap::new();
    for tensor in &workload.tensors {
        if tensor.id.is_empty() || tensor.dtype_bytes == 0 || !layout_valid(&tensor.layout, tensor.shape.len()) { return Err(format!("invalid tensor metadata for {}", tensor.id)); }
        let count = elements(&tensor.shape)?;
        if tensors.insert(tensor.id.clone(), (tensor, count)).is_some() { return Err(format!("duplicate tensor {}", tensor.id)); }
    }
    let mut producers = BTreeMap::new();
    let mut readers: BTreeMap<&str, usize> = BTreeMap::new();
    for (index, op) in workload.operators.iter().enumerate() {
        if op.id.is_empty() || op.outputs.is_empty() { return Err("operators require an id and at least one output".into()); }
        for input in &op.inputs {
            if !tensors.contains_key(input) { return Err(format!("operator {} references unknown input {input}", op.id)); }
            *readers.entry(input).or_default() += 1;
        }
        for output in &op.outputs {
            if !tensors.contains_key(output) { return Err(format!("operator {} references unknown output {output}", op.id)); }
            if producers.insert(output.clone(), index).is_some() { return Err(format!("tensor {output} has multiple writers")); }
        }
    }
    let mut candidates = Vec::new();
    for start in 0..workload.operators.len() {
        for end in start + 1..workload.operators.len() {
            let group = &workload.operators[start..=end];
            let mut reasons = BTreeSet::new();
            let last = &group[group.len() - 1];
            if group.iter().any(|op| op.synchronization_barrier) { reasons.insert("synchronization_barrier".to_string()); }
            if group.iter().any(|op| op.side_effect != SideEffect::None) { reasons.insert("side_effect".to_string()); }
            if group.iter().any(|op| matches!(op.kind, OperatorKind::Reduction { .. })) { reasons.insert("reduction_boundary".to_string()); }
            let mut intermediate_bytes = 0_u64;
            for producer in &group[..group.len() - 1] {
                for output in &producer.outputs {
                    let tensor = tensors[output.as_str()].0;
                    if readers.get(output.as_str()).copied().unwrap_or(0) > 1 { reasons.insert("intermediate_has_external_consumer".into()); }
                    if workload.aliasing.iter().any(|pair| pair.contains(output)) { reasons.insert("aliased_write".into()); }
                    if let Some(next) = group.iter().skip_while(|op| op.id != producer.id).nth(1) {
                        if next.inputs.iter().any(|input| input == output) {
                            if !broadcastable(&tensor.shape, &tensors[&next.outputs[0]].0.shape) { reasons.insert("shape_mismatch".into()); }
                            if tensors[output.as_str()].0.layout != tensors[&next.outputs[0]].0.layout { reasons.insert("incompatible_layouts".into()); }
                        }
                    }
                    intermediate_bytes = intermediate_bytes.checked_add(tensors[output.as_str()].1 * u64::from(tensor.dtype_bytes)).ok_or("traffic estimate overflows")?;
                }
            }
            for pair in &workload.aliasing {
                if group.iter().any(|op| op.outputs.contains(&pair[0]) || op.outputs.contains(&pair[1])) { reasons.insert("aliased_write".into()); }
            }
            let mut unique_reads = BTreeSet::new();
            for op in group { for input in &op.inputs { if producers.get(input).is_none_or(|&p| p < start) { unique_reads.insert(input.clone()); } } }
            let mut unique_writes = BTreeSet::new();
            for output in &last.outputs { unique_writes.insert(output.clone()); }
            let read_bytes = unique_reads.iter().try_fold(0_u64, |sum, id| { let (tensor, count) = tensors[id.as_str()]; sum.checked_add(count * u64::from(tensor.dtype_bytes)).ok_or("traffic estimate overflows") })?;
            let write_bytes = unique_writes.iter().try_fold(0_u64, |sum, id| { let (tensor, count) = tensors[id.as_str()]; sum.checked_add(count * u64::from(tensor.dtype_bytes)).ok_or("traffic estimate overflows") })?;
            let fused_bytes = read_bytes.checked_add(write_bytes).ok_or("traffic estimate overflows")?;
            let mut unfused_bytes = 0_u64;
            for op in group {
                for id in &op.inputs { let (tensor, count) = tensors[id.as_str()]; unfused_bytes = unfused_bytes.checked_add(count * u64::from(tensor.dtype_bytes)).ok_or("traffic estimate overflows")?; }
                for id in &op.outputs { let (tensor, count) = tensors[id.as_str()]; unfused_bytes = unfused_bytes.checked_add(count * u64::from(tensor.dtype_bytes)).ok_or("traffic estimate overflows")?; }
            }
            let live_values = group.iter().map(|op| u64::from(op.live_values_per_element)).sum::<u64>();
            candidates.push(Candidate {
                operators: group.iter().map(|op| op.id.clone()).collect(), legal: reasons.is_empty(),
                rejection_reasons: reasons.into_iter().collect(),
                cost: Cost { unfused_global_bytes: unfused_bytes, fused_global_bytes: fused_bytes, intermediate_materialization_bytes: intermediate_bytes,
                    launches_before: group.len(), launches_after: 1, launch_reduction: group.len() - 1,
                    estimated_live_values_per_element: live_values,
                    register_pressure_risk: if live_values >= 32 { "high" } else if live_values >= 16 { "moderate" } else { "low" }.into() },
            });
        }
    }
    candidates.sort_by(|a, b| b.legal.cmp(&a.legal).then_with(|| b.cost.unfused_global_bytes.saturating_sub(b.cost.fused_global_bytes).cmp(&a.cost.unfused_global_bytes.saturating_sub(a.cost.fused_global_bytes))).then_with(|| a.operators.cmp(&b.operators)));
    Ok(Report { schema_version: 1, candidates })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Workload {
        Workload { schema_version: 1, tensors: vec![
            Tensor { id:"x".into(), shape:vec![8,1], dtype_bytes:4, layout:Layout::Contiguous{order:vec![0,1]} },
            Tensor { id:"y".into(), shape:vec![8,4], dtype_bytes:4, layout:Layout::Contiguous{order:vec![0,1]} },
            Tensor { id:"z".into(), shape:vec![8,4], dtype_bytes:4, layout:Layout::Contiguous{order:vec![0,1]} },
        ], operators: vec![
            Operator{id:"broadcast".into(),kind:OperatorKind::Pointwise,inputs:vec!["x".into()],outputs:vec!["y".into()],side_effect:SideEffect::None,synchronization_barrier:false,live_values_per_element:2},
            Operator{id:"activation".into(),kind:OperatorKind::Pointwise,inputs:vec!["y".into()],outputs:vec!["z".into()],side_effect:SideEffect::None,synchronization_barrier:false,live_values_per_element:3},
        ], aliasing:vec![] }
    }

    #[test]
    fn legal_broadcast_chain_reduces_traffic_and_launches_deterministically() {
        let report = analyze(&base()).unwrap();
        let candidate = report.candidates.iter().find(|candidate| candidate.operators == ["broadcast", "activation"]).unwrap();
        assert!(candidate.legal);
        assert_eq!(candidate.cost.launch_reduction, 1);
        assert_eq!(candidate.cost.fused_global_bytes, 160);
        assert!(candidate.cost.unfused_global_bytes > candidate.cost.fused_global_bytes);
        assert_eq!(serde_json::to_string(&report).unwrap(), serde_json::to_string(&analyze(&base()).unwrap()).unwrap());
    }

    #[test]
    fn reports_layout_reduction_alias_and_shape_boundaries() {
        let mut input = base();
        input.tensors[1].layout = Layout::Strided { strides: vec![4,1] };
        input.operators[1].kind = OperatorKind::Reduction { axes: vec![1], keep_dims: true };
        input.aliasing.push(["y".into(), "z".into()]);
        input.tensors[1].shape = vec![8,2];
        let candidate = analyze(&input).unwrap().candidates.into_iter().find(|candidate| candidate.operators == ["broadcast", "activation"]).unwrap();
        assert!(!candidate.legal);
        for reason in ["incompatible_layouts", "reduction_boundary", "aliased_write", "shape_mismatch"] { assert!(candidate.rejection_reasons.iter().any(|item| item == reason), "missing {reason}"); }
    }
}
