use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Instant;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    pub name: String,
    pub launch_us: f64,
    pub sync_us: f64,
    pub peak_tflops: f64,
    pub bandwidth_gbs: f64,
}
impl Default for Device {
    fn default() -> Self {
        Self {
            name: "generic-gpu".into(),
            launch_us: 5.0,
            sync_us: 1.0,
            peak_tflops: 20.0,
            bandwidth_gbs: 800.0,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Op {
    pub id: String,
    pub kind: String,
    pub elements: u64,
    #[serde(default = "one_f64")]
    pub flops_per_element: f64,
    #[serde(default = "two")]
    pub bytes_per_element: f64,
    #[serde(default)]
    pub syncs: u64,
    #[serde(default)]
    pub fusible_with_next: bool,
    #[serde(default)]
    pub fusion_extra_bytes: u64,
    #[serde(default)]
    pub fused_register_penalty: f64,
}
fn one_f64() -> f64 {
    1.0
}
fn one_u64() -> u64 {
    1
}
fn two() -> f64 {
    2.0
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scenario {
    pub version: u32,
    #[serde(default)]
    pub device: Device,
    pub graphs: Vec<Graph>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Graph {
    pub id: String,
    pub ops: Vec<Op>,
    #[serde(default = "one_u64")]
    pub batch_size: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_occupancy")]
    pub occupancy_penalty: f64,
    #[serde(default = "default_batch")]
    pub batch_size: u64,
}
fn default_occupancy() -> f64 {
    0.15
}
fn default_batch() -> u64 {
    1
}
impl Default for Config {
    fn default() -> Self {
        Self {
            occupancy_penalty: default_occupancy(),
            batch_size: default_batch(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Estimate {
    pub kernels: usize,
    pub launches: usize,
    pub flops: f64,
    pub bytes: f64,
    pub compute_us: f64,
    pub memory_us: f64,
    pub launch_us: f64,
    pub sync_us: f64,
    pub total_us: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GraphReport {
    pub id: String,
    pub shape: u64,
    pub unfused: Estimate,
    pub fused: Estimate,
    pub batched: Estimate,
    pub recommendation: String,
    pub sensitivity_us: Sensitivity,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Sensitivity {
    pub launch_low_us: f64,
    pub launch_high_us: f64,
    pub fusion_overhead_low_us: f64,
    pub fusion_overhead_high_us: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Report {
    pub version: u32,
    pub assumptions: Vec<String>,
    pub graphs: Vec<GraphReport>,
}
#[derive(Debug)]
pub enum Error {
    Version(u32),
    Invalid(String),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}

fn validate(d: &Device, g: &Graph, cfg: &Config) -> Result<(), Error> {
    if !d.launch_us.is_finite()
        || d.launch_us < 0.0
        || !d.sync_us.is_finite()
        || d.sync_us < 0.0
        || !d.peak_tflops.is_finite()
        || d.peak_tflops <= 0.0
        || !d.bandwidth_gbs.is_finite()
        || d.bandwidth_gbs <= 0.0
    {
        return Err(Error::Invalid(
            "device rates and costs must be finite; rates must be positive".into(),
        ));
    }
    if !cfg.occupancy_penalty.is_finite()
        || cfg.occupancy_penalty < 0.0
        || cfg.occupancy_penalty >= 1.0
        || cfg.batch_size == 0
        || g.batch_size == 0
    {
        return Err(Error::Invalid(
            "occupancy penalty must be in [0,1), and batch sizes must be positive".into(),
        ));
    }
    for o in &g.ops {
        if o.id.is_empty()
            || o.elements == 0
            || !o.flops_per_element.is_finite()
            || o.flops_per_element < 0.0
            || !o.bytes_per_element.is_finite()
            || o.bytes_per_element < 0.0
            || !o.fused_register_penalty.is_finite()
            || o.fused_register_penalty < 0.0
        {
            return Err(Error::Invalid(format!("invalid operation {}", o.id)));
        }
    }
    Ok(())
}
fn estimate(
    d: &Device,
    ops: &[Op],
    kernels: usize,
    scale: u64,
    extra_bytes: f64,
    penalty: f64,
    sync_scale: f64,
) -> Estimate {
    let flops: f64 = ops
        .iter()
        .map(|o| o.elements as f64 * o.flops_per_element * scale as f64)
        .sum();
    let bytes: f64 = ops
        .iter()
        .map(|o| o.elements as f64 * o.bytes_per_element * scale as f64)
        .sum::<f64>()
        + extra_bytes;
    let compute_us = flops / (d.peak_tflops * 1e6) / (1.0 - penalty);
    let memory_us = bytes / (d.bandwidth_gbs * 1e3);
    let launch_us = kernels as f64 * d.launch_us;
    let sync_count: u64 = ops.iter().map(|o| o.syncs).sum();
    let sync_us = sync_count as f64 * d.sync_us * sync_scale;
    let total_us = compute_us.max(memory_us) + launch_us + sync_us;
    Estimate {
        kernels,
        launches: kernels,
        flops,
        bytes,
        compute_us,
        memory_us,
        launch_us,
        sync_us,
        total_us,
    }
}
pub fn analyze(s: &Scenario, cfg: &Config) -> Result<Report, Error> {
    if s.version != 1 {
        return Err(Error::Version(s.version));
    }
    let mut reports = Vec::new();
    for g in &s.graphs {
        validate(&s.device, g, cfg)?;
        let n = g.ops.len();
        let unfused = estimate(&s.device, &g.ops, n, g.batch_size, 0.0, 0.0, 1.0);
        let mut fused_kernels = 0usize;
        let mut extra = 0u64;
        let mut penalty = 0.0f64;
        for (i, op) in g.ops.iter().enumerate() {
            if i == 0 || !g.ops[i - 1].fusible_with_next {
                fused_kernels += 1;
            }
            if op.fusible_with_next {
                extra = extra.saturating_add(op.fusion_extra_bytes);
            }
            penalty = penalty.max(op.fused_register_penalty);
        }
        let fused = estimate(
            &s.device,
            &g.ops,
            fused_kernels,
            g.batch_size,
            extra as f64,
            penalty.max(if fused_kernels < n {
                cfg.occupancy_penalty
            } else {
                0.0
            }),
            1.0,
        );
        let batch_size = cfg.batch_size;
        let graph_repetitions = batch_size as f64;
        let mut batched = estimate(&s.device, &g.ops, n, g.batch_size, 0.0, 0.0, 1.0);

        batched.kernels = n;
        batched.launches = batched.kernels;
        batched.launch_us = batched.kernels as f64 * s.device.launch_us / graph_repetitions;
        batched.total_us = (batched.compute_us.max(batched.memory_us) + batched.sync_us)
            / graph_repetitions
            + batched.launch_us;
        let batched_per_item = batched.total_us;
        let unfused_per_item = unfused.total_us;
        let fused_per_item = fused.total_us;
        let best = if fused_per_item <= unfused_per_item && fused_per_item <= batched_per_item {
            "fuse"
        } else if batched_per_item <= unfused_per_item && batched_per_item < fused_per_item {
            "batch"
        } else {
            "unfused"
        };
        let half_launch = Scenario {
            device: Device {
                launch_us: s.device.launch_us * 0.5,
                ..s.device.clone()
            },
            ..s.clone()
        };
        let double_launch = Scenario {
            device: Device {
                launch_us: s.device.launch_us * 2.0,
                ..s.device.clone()
            },
            ..s.clone()
        };
        let launch_low =
            estimate(&half_launch.device, &g.ops, n, g.batch_size, 0.0, 0.0, 1.0).total_us;
        let launch_high = estimate(
            &double_launch.device,
            &g.ops,
            n,
            g.batch_size,
            0.0,
            0.0,
            1.0,
        )
        .total_us;
        let overhead_low = estimate(
            &s.device,
            &g.ops,
            fused_kernels,
            g.batch_size,
            0.0,
            penalty,
            1.0,
        )
        .total_us;
        let overhead_high = estimate(
            &s.device,
            &g.ops,
            fused_kernels,
            g.batch_size,
            (extra as f64) * 2.0,
            penalty,
            1.0,
        )
        .total_us;
        reports.push(GraphReport {
            id: g.id.clone(),
            shape: g.ops.iter().map(|o| o.elements).max().unwrap_or(0),
            unfused,
            fused,
            batched,
            recommendation: best.into(),
            sensitivity_us: Sensitivity {
                launch_low_us: launch_low,
                launch_high_us: launch_high,
                fusion_overhead_low_us: overhead_low,
                fusion_overhead_high_us: overhead_high,
            },
        });
    }
    Ok(Report { version: 1, assumptions: vec!["Compute and memory execute concurrently; the slower roofline dominates.".into(), "Launch and synchronization costs add to roofline execution time.".into(), "Fusion retains per-op traffic and adds declared fusion_extra_bytes; internal intermediates are not implicitly removed.".into(), "Fused occupancy penalty is max(config occupancy_penalty, per-op fused_register_penalty).".into()], graphs: reports })
}

pub fn generate(seed: u64, graph_count: usize, ops_per_graph: usize) -> Scenario {
    let mut x = seed;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let graphs = (0..graph_count)
        .map(|g| {
            let ops = (0..ops_per_graph)
                .map(|i| {
                    let n = 256 + next() % 1_000_000;
                    Op {
                        id: format!("op-{i}"),
                        kind: ["elementwise", "reduction", "matmul"][(next() as usize) % 3].into(),
                        elements: n,
                        flops_per_element: 2.0 + (next() % 32) as f64,
                        bytes_per_element: 4.0,
                        syncs: u64::from(i % 8 == 0),
                        fusible_with_next: i + 1 < ops_per_graph && next() % 2 == 0,
                        fusion_extra_bytes: next() % 1024,
                        fused_register_penalty: (next() % 25) as f64 / 100.0,
                    }
                })
                .collect();
            Graph {
                id: format!("generated-{g}"),
                ops,
                batch_size: 1,
            }
        })
        .collect();
    Scenario {
        version: 1,
        device: Device::default(),
        graphs,
    }
}
pub fn benchmark(seed: u64, graph_count: usize, ops_per_graph: usize) -> (usize, f64) {
    let scenario = generate(seed, graph_count, ops_per_graph);
    let start = Instant::now();
    let _ = analyze(&scenario, &Config::default());
    (
        graph_count.saturating_mul(ops_per_graph),
        start.elapsed().as_secs_f64(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recommendations_track_launch_and_fusion_cost_and_are_deterministic() {
        let base: Scenario =
            serde_json::from_str(include_str!("../fixtures/scenarios.json")).unwrap();
        let cfg = Config {
            batch_size: 1,
            ..Config::default()
        };
        let a = analyze(&base, &cfg).unwrap();
        let b = analyze(&base, &cfg).unwrap();
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert_eq!(a.graphs[0].recommendation, "fuse");
        let mut high_launch = base.clone();
        high_launch.graphs[0]
            .ops
            .iter_mut()
            .for_each(|o| o.fused_register_penalty = 0.0);
        let high = analyze(
            &high_launch,
            &Config {
                occupancy_penalty: 0.0,
                batch_size: 1,
            },
        )
        .unwrap();
        assert_eq!(high.graphs[0].recommendation, "fuse");
        let mut low_launch = high_launch;
        low_launch.device.launch_us = 0.001;
        low_launch.graphs[0].ops.iter_mut().for_each(|o| {
            o.fused_register_penalty = 0.999;
        });
        let low = analyze(
            &low_launch,
            &Config {
                occupancy_penalty: 0.0,
                batch_size: 1,
            },
        )
        .unwrap();
        assert_ne!(low.graphs[0].recommendation, "fuse");
        let mut costly_fusion = base;
        costly_fusion.graphs[1]
            .ops
            .iter_mut()
            .for_each(|o| o.fusion_extra_bytes = 100_000_000);
        assert_ne!(
            analyze(&costly_fusion, &cfg).unwrap().graphs[1].recommendation,
            "fuse"
        );
    }
    #[test]
    fn rejects_invalid_inputs_and_empty_graph_is_safe() {
        let mut s = Scenario {
            version: 1,
            device: Device::default(),
            graphs: vec![Graph {
                id: "empty".into(),
                ops: vec![],
                batch_size: 1,
            }],
        };
        assert_eq!(
            analyze(&s, &Config::default()).unwrap().graphs[0]
                .unfused
                .total_us,
            0.0
        );
        s.version = 2;
        assert!(analyze(&s, &Config::default()).is_err());
    }
}
