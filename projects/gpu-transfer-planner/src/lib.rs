use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Scenario {
    pub version: u32,
    #[serde(default)]
    pub device: Device,
    pub transfers: Vec<Transfer>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Device {
    pub name: String,
    /// Effective PCIe/link bandwidth in decimal GB/s.
    pub bandwidth_gbs: f64,
    /// Cost per DMA submission in microseconds.
    pub launch_us: f64,
    pub sync_us: f64,
    /// Pageable host-memory staging bandwidth in decimal GB/s.
    pub pageable_stage_gbs: f64,
}

impl Default for Device {
    fn default() -> Self {
        Self {
            name: "generic-device".into(),
            bandwidth_gbs: 24.0,
            launch_us: 5.0,
            sync_us: 1.0,
            pageable_stage_gbs: 20.0,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Transfer {
    pub id: String,
    pub bytes: u64,
    pub direction: Direction,
    #[serde(default = "one")]
    pub reuse_interval: u64,
    #[serde(default = "one")]
    pub alignment: u64,
    #[serde(default)]
    pub sync_points: u64,
}

fn one() -> u64 {
    1
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    HostToDevice,
    DeviceToHost,
    Bidirectional,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SearchConfig {
    #[serde(default = "default_batch")]
    pub batch_sizes: Vec<u64>,
    #[serde(default = "default_pool")]
    pub pool_budget_bytes: u64,
    #[serde(default)]
    pub max_candidates: usize,
}
fn default_batch() -> Vec<u64> {
    vec![1, 4, 16]
}
fn default_pool() -> u64 {
    64 * 1024 * 1024
}
impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            batch_sizes: default_batch(),
            pool_budget_bytes: default_pool(),
            max_candidates: 32,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Candidate {
    pub strategy: String,
    pub batch_size: u64,
    pub estimated_latency_us: f64,
    pub memory_footprint_bytes: u64,
    pub transfer_volume_bytes: u64,
    pub launch_overhead_us: f64,
    pub staging_overhead_us: f64,
    pub synchronization_us: f64,
    pub feasible: bool,
    pub explanation: String,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub version: u32,
    pub candidates: Vec<Candidate>,
    pub assumptions: Vec<String>,
}

#[derive(Debug)]
pub enum Error {
    Version(u32),
    Invalid(String),
    Overflow(&'static str),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}

fn aligned(bytes: u64, alignment: u64) -> Result<u64, Error> {
    if bytes == 0 {
        return Ok(0);
    }
    bytes
        .checked_add(alignment - 1)
        .map(|n| n / alignment * alignment)
        .ok_or(Error::Overflow("aligned transfer size"))
}

fn validate(s: &Scenario, c: &SearchConfig) -> Result<(), Error> {
    if s.version != 1 {
        return Err(Error::Version(s.version));
    }
    let d = &s.device;
    if d.name.is_empty()
        || !d.bandwidth_gbs.is_finite()
        || d.bandwidth_gbs <= 0.0
        || !d.pageable_stage_gbs.is_finite()
        || d.pageable_stage_gbs <= 0.0
        || !d.launch_us.is_finite()
        || d.launch_us < 0.0
        || !d.sync_us.is_finite()
        || d.sync_us < 0.0
    {
        return Err(Error::Invalid(
            "device rates must be positive and costs nonnegative finite values".into(),
        ));
    }
    if c.max_candidates == 0 || c.batch_sizes.is_empty() || c.batch_sizes.contains(&0) {
        return Err(Error::Invalid(
            "candidate bound and batch sizes must be positive".into(),
        ));
    }
    for t in &s.transfers {
        if t.id.is_empty() || t.alignment == 0 || t.reuse_interval == 0 {
            return Err(Error::Invalid(format!("invalid transfer {}", t.id)));
        }
        aligned(t.bytes, t.alignment)?;
    }
    Ok(())
}

pub fn plan(s: &Scenario, c: &SearchConfig) -> Result<Report, Error> {
    validate(s, c)?;
    let mut candidates = Vec::new();
    for &(pinned, batched, reuse) in &[
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (true, true, true),
    ] {
        for &batch in &c.batch_sizes {
            if candidates.len() >= c.max_candidates {
                break;
            }
            let mut volume = 0u64;
            let mut footprint = 0u64;
            let mut syncs = 0u64;
            let mut stage_bytes = 0u64;
            for t in &s.transfers {
                let rounded = aligned(t.bytes, t.alignment)?;
                let directional = if t.direction == Direction::Bidirectional {
                    rounded
                        .checked_mul(2)
                        .ok_or(Error::Overflow("bidirectional volume"))?
                } else {
                    rounded
                };
                volume = volume
                    .checked_add(directional)
                    .ok_or(Error::Overflow("transfer volume"))?;
                let copies = if reuse {
                    1
                } else {
                    batch.min(t.reuse_interval)
                };
                footprint = footprint
                    .checked_add(
                        rounded
                            .checked_mul(copies)
                            .ok_or(Error::Overflow("buffer footprint"))?,
                    )
                    .ok_or(Error::Overflow("buffer footprint"))?;
                syncs = syncs
                    .checked_add(t.sync_points)
                    .ok_or(Error::Overflow("synchronization count"))?;
                if !pinned {
                    stage_bytes = stage_bytes
                        .checked_add(directional)
                        .ok_or(Error::Overflow("staging volume"))?;
                }
            }
            let launches = if batched {
                ((s.transfers.len() as u64).saturating_add(batch - 1)) / batch
            } else {
                s.transfers.len() as u64
            };
            let launch_us = launches as f64 * s.device.launch_us;
            let staging_overhead_us = stage_bytes as f64 / (s.device.pageable_stage_gbs * 1e3);
            let sync_us = syncs as f64 * s.device.sync_us;
            let transfer_us = volume as f64 / (s.device.bandwidth_gbs * 1e3);
            let feasible = !reuse || footprint <= c.pool_budget_bytes;
            let memory_footprint_bytes = footprint;
            let mode = if pinned { "pinned" } else { "pageable" };
            let batching = if batched { "batched" } else { "unbatched" };
            let pooling = if reuse {
                "reusable-pool"
            } else {
                "per-transfer-buffers"
            };
            candidates.push(Candidate {
                strategy: format!("{mode}/{batching}/{pooling}"),
                batch_size: batch,
                estimated_latency_us: transfer_us + staging_overhead_us + launch_us + sync_us,
                memory_footprint_bytes,
                transfer_volume_bytes: volume,
                launch_overhead_us: launch_us,
                staging_overhead_us,
                synchronization_us: sync_us,
                feasible,
                explanation: if !feasible {
                    format!(
                        "requires {footprint} bytes, exceeding pool budget {}",
                        c.pool_budget_bytes
                    )
                } else if reuse {
                    "reuses one aligned buffer per transfer; pool fits budget".into()
                } else if batched {
                    "amortizes DMA launch submissions across the configured batch".into()
                } else if !pinned {
                    "includes pageable host staging-copy cost".into()
                } else {
                    "uses pinned host buffers without pool reuse".into()
                },
            });
        }
    }
    candidates.sort_by(|a, b| match (a.feasible, b.feasible) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.estimated_latency_us.total_cmp(&b.estimated_latency_us),
    });
    Ok(Report { version: 1, candidates, assumptions: vec!["Bandwidth is effective decimal GB/s; bytes are rounded up to each transfer alignment.".into(), "Latency is serialized link, pageable staging, launch, and synchronization cost. No GPU is required.".into(), "Each transfer is submitted once per batch group; reuse retains one aligned buffer per transfer.".into()] })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scenario(bytes: u64, align: u64) -> Scenario {
        Scenario {
            version: 1,
            device: Device::default(),
            transfers: vec![Transfer {
                id: "x".into(),
                bytes,
                direction: Direction::HostToDevice,
                reuse_interval: 4,
                alignment: align,
                sync_points: 1,
            }],
        }
    }
    #[test]
    fn zero_and_alignment_boundary_are_valid() {
        let zero = plan(&scenario(0, 64), &SearchConfig::default()).unwrap();
        assert!(zero.candidates.iter().all(|c| c.transfer_volume_bytes == 0));
        let edge = plan(&scenario(64, 64), &SearchConfig::default()).unwrap();
        assert_eq!(edge.candidates[0].transfer_volume_bytes, 64);
    }
    #[test]
    fn batching_reduces_launch_cost_and_pool_budget_is_enforced() {
        let mut s = scenario(1024, 256);
        s.transfers.push(Transfer {
            id: "y".into(),
            ..s.transfers[0].clone()
        });
        let c = SearchConfig {
            batch_sizes: vec![1, 2],
            pool_budget_bytes: 1024,
            max_candidates: 8,
        };
        let r = plan(&s, &c).unwrap();
        let unbatched = r
            .candidates
            .iter()
            .find(|x| x.strategy.contains("unbatched") && x.batch_size == 2)
            .unwrap();
        let batched = r
            .candidates
            .iter()
            .find(|x| x.strategy.contains("batched") && x.batch_size == 2)
            .unwrap();
        assert!(batched.launch_overhead_us < unbatched.launch_overhead_us);
        assert!(r
            .candidates
            .iter()
            .any(|x| x.strategy.contains("reusable-pool") && !x.feasible));
    }
    #[test]
    fn overflow_is_reported_and_output_is_deterministic() {
        assert!(matches!(
            plan(&scenario(u64::MAX, 64), &SearchConfig::default()),
            Err(Error::Overflow(_))
        ));
        let s = scenario(1000, 128);
        let c = SearchConfig::default();
        assert_eq!(
            serde_json::to_vec(&plan(&s, &c).unwrap()).unwrap(),
            serde_json::to_vec(&plan(&s, &c).unwrap()).unwrap()
        );
    }
}
