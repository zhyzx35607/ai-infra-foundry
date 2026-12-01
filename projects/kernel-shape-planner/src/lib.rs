use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpKind { Matmul, Convolution, Reduction, Elementwise }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Workload {
    pub id: String,
    pub operation: OpKind,
    pub dimensions: Vec<u64>,
    pub strides: Vec<u64>,
    pub dtype: String,
    pub frequency: u64,
    #[serde(default)]
    pub latency_us: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Policy {
    pub max_families: usize,
    pub max_padding_waste: f64,
    pub bucket_power_of_two: bool,
}

impl Default for Policy {
    fn default() -> Self { Self { max_families: 16, max_padding_waste: 0.25, bucket_power_of_two: true } }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Family {
    pub id: usize,
    pub operation: OpKind,
    pub dtype: String,
    pub dimensions: Vec<u64>,
    pub member_ids: Vec<String>,
    pub frequency: u64,
    pub padding_waste: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "path", rename_all = "snake_case")]
pub enum Dispatch { Specialized { family_id: usize }, Fallback }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub families: Vec<Family>,
    pub assignments: BTreeMap<String, Dispatch>,
    pub diagnostics: Diagnostics,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Diagnostics {
    pub shape_coverage: f64,
    pub frequency_coverage: f64,
    pub fallback_shapes: usize,
    pub fallback_frequency: u64,
    pub generated_kernel_count: usize,
    pub estimated_padding_waste: f64,
    pub observed_latency_weighted_us: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key { operation: OpKind, dtype: String, dimensions: Vec<u64>, strides: Vec<u64> }

fn normalize(value: u64, bucket: bool) -> u64 {
    if !bucket || value <= 1 { return value; }
    value.checked_next_power_of_two().unwrap_or(value)
}

pub fn plan(workloads: &[Workload], policy: &Policy) -> Plan {
    let total_freq: u64 = workloads.iter().map(|w| w.frequency).sum();
    let mut groups: BTreeMap<Key, Vec<&Workload>> = BTreeMap::new();
    for w in workloads {
        let dimensions = w.dimensions.iter().map(|&d| normalize(d, policy.bucket_power_of_two)).collect();
        groups.entry(Key { operation: w.operation.clone(), dtype: w.dtype.clone(), dimensions, strides: w.strides.clone() }).or_default().push(w);
    }
    let mut candidates: Vec<(Key, Vec<&Workload>, f64, u64)> = groups.into_iter().map(|(k, members)| {
        let padded: u128 = k.dimensions.iter().map(|&x| x as u128).product();
        let mut waste: f64 = 0.0;
        for m in &members {
            let actual: u128 = m.dimensions.iter().map(|&x| x as u128).product();
            waste = waste.max(if padded == 0 { 0.0 } else { (padded.saturating_sub(actual)) as f64 / padded as f64 });
        }
        let freq = members.iter().map(|m| m.frequency).sum();
        (k, members, waste, freq)
    }).collect();
    candidates.sort_by(|a,b| b.3.cmp(&a.3).then_with(|| a.0.cmp(&b.0)));
    let mut selected = Vec::new();
    for candidate in candidates {
        if selected.len() < policy.max_families && candidate.2 <= policy.max_padding_waste { selected.push(candidate); }
    }
    selected.sort_by(|a,b| a.0.cmp(&b.0));
    let mut assignments = BTreeMap::new();
    let mut families = Vec::new();
    let mut specialized_shapes = 0usize;
    let mut specialized_freq = 0u64;
    let mut waste_sum = 0.0;
    let mut lat_sum = 0.0;
    let mut lat_weight = 0u64;
    for (id, (key, members, waste, freq)) in selected.into_iter().enumerate() {
        let ids: BTreeSet<_> = members.iter().map(|m| m.id.clone()).collect();
        for member in &members { assignments.insert(member.id.clone(), Dispatch::Specialized { family_id: id }); }
        specialized_shapes += members.len();
        specialized_freq += freq;
        waste_sum += waste * freq as f64;
        for m in members { if let Some(lat) = m.latency_us { lat_sum += lat * m.frequency as f64; lat_weight += m.frequency; } }
        families.push(Family { id, operation: key.operation, dtype: key.dtype, dimensions: key.dimensions, member_ids: ids.into_iter().collect(), frequency: freq, padding_waste: waste });
    }
    let fallback_shapes = workloads.len().saturating_sub(specialized_shapes);
    let fallback_frequency = total_freq.saturating_sub(specialized_freq);
    for w in workloads { assignments.entry(w.id.clone()).or_insert(Dispatch::Fallback); }
    Plan { diagnostics: Diagnostics { shape_coverage: ratio(specialized_shapes as u64, workloads.len() as u64), frequency_coverage: ratio(specialized_freq, total_freq), fallback_shapes, fallback_frequency, generated_kernel_count: families.len(), estimated_padding_waste: if specialized_freq == 0 { 0.0 } else { waste_sum / specialized_freq as f64 }, observed_latency_weighted_us: (lat_weight > 0).then_some(lat_sum / lat_weight as f64) }, families, assignments }
}

fn ratio(a: u64, b: u64) -> f64 { if b == 0 { 0.0 } else { a as f64 / b as f64 } }

#[cfg(test)]
mod tests {
    use super::*;
    fn w(id: &str, n: u64, freq: u64) -> Workload { Workload { id: id.into(), operation: OpKind::Elementwise, dimensions: vec![n], strides: vec![1], dtype: "f16".into(), frequency: freq, latency_us: None } }
    #[test]
    fn deterministic_and_budgeted_with_outlier() {
        let data = vec![w("a", 8, 100), w("b", 9, 80), w("rare", 257, 1)];
        let policy = Policy { max_families: 1, max_padding_waste: 0.2, bucket_power_of_two: true };
        let first = plan(&data, &policy);
        let second = plan(&data, &policy);
        assert_eq!(serde_json::to_string(&first).unwrap(), serde_json::to_string(&second).unwrap());
        assert!(first.families.len() <= 1);
        assert_eq!(first.diagnostics.fallback_frequency, 81);
        assert!(first.families.iter().all(|f| f.padding_waste <= policy.max_padding_waste));
    }
    #[test]
    fn skewed_frequency_prefers_common_shape_and_empty_input_is_finite() {
        let data = vec![w("cold", 8, 1), w("hot", 64, 1000)];
        let p = plan(&data, &Policy { max_families: 1, max_padding_waste: 0.0, bucket_power_of_two: true });
        assert_eq!(p.assignments["hot"], Dispatch::Specialized { family_id: 0 });
        assert_eq!(plan(&[], &Policy::default()).diagnostics.frequency_coverage, 0.0);
    }
}
