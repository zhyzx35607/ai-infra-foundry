use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Input {
    pub shards: Vec<Shard>,
    pub sources: Vec<Source>,
    pub devices: Vec<Device>,
    pub links: Vec<Link>,
    pub parallel_reads: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Shard {
    pub id: String,
    pub bytes: u64,
    pub source: String,
    pub device: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Source {
    pub id: String,
    pub read_bytes_per_second: u64,
    pub max_parallel_reads: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub kind: DeviceKind,
    pub capacity_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Host,
    Accelerator,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Link {
    pub from: String,
    pub to: String,
    pub bytes_per_second: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub feasible: bool,
    pub placement_feasible: bool,
    pub reasons: Vec<String>,
    pub policies: Vec<PolicyReport>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PolicyReport {
    pub policy: String,
    pub feasible: bool,
    pub makespan_seconds: f64,
    pub critical_path_seconds: f64,
    pub bottlenecks: Vec<String>,
    pub peak_memory: Vec<MemoryPeak>,
    pub transfers: Vec<Transfer>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryPeak {
    pub device: String,
    pub capacity_bytes: u64,
    pub peak_bytes: u64,
    pub shard_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Transfer {
    pub shard_id: String,
    pub source: String,
    pub destination: String,
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub staging_bytes: u64,
}

#[derive(Clone)]
struct Work {
    shard: Shard,
    start: f64,
    end: f64,
}

pub fn plan(input: &Input) -> Result<Report, String> {
    validate(input)?;
    let devices: BTreeMap<&str, &Device> =
        input.devices.iter().map(|d| (d.id.as_str(), d)).collect();
    let sources: BTreeMap<&str, &Source> =
        input.sources.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut reasons = Vec::new();
    for device in &input.devices {
        let total = input
            .shards
            .iter()
            .filter(|s| s.device == device.id)
            .try_fold(0u64, |sum, s| sum.checked_add(s.bytes))
            .ok_or("placement size overflow")?;
        if total > device.capacity_bytes {
            reasons.push(format!(
                "device {} requires {total} bytes but capacity is {}",
                device.id, device.capacity_bytes
            ));
        }
    }
    let placement_feasible = reasons.is_empty();
    let mut policies = Vec::new();
    for policy in ["sequential", "parallel", "staged"] {
        policies.push(simulate(
            input,
            &devices,
            &sources,
            policy,
            placement_feasible,
        ));
    }
    Ok(Report {
        feasible: placement_feasible,
        placement_feasible,
        reasons,
        policies,
    })
}

fn simulate(
    input: &Input,
    devices: &BTreeMap<&str, &Device>,
    sources: &BTreeMap<&str, &Source>,
    policy: &str,
    placement_feasible: bool,
) -> PolicyReport {
    let mut ordered = input.shards.clone();
    ordered.sort_by(|a, b| a.id.cmp(&b.id));
    let mut source_slots: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut link_free: BTreeMap<(String, String), f64> = BTreeMap::new();
    let mut works = Vec::new();
    for shard in ordered {
        let source = sources[shard.source.as_str()];
        let device = devices[shard.device.as_str()];
        let route = (source.id.clone(), device.id.clone());
        let bandwidth = input
            .links
            .iter()
            .find(|l| l.from == source.id && l.to == device.id)
            .map(|l| l.bytes_per_second)
            .unwrap_or(source.read_bytes_per_second);
        let slots = source_slots
            .entry(source.id.clone())
            .or_insert_with(|| vec![0.0; source.max_parallel_reads]);
        let slot = if policy == "sequential" {
            0
        } else {
            slots
                .iter()
                .enumerate()
                .take(if policy == "parallel" {
                    input.parallel_reads
                } else {
                    source.max_parallel_reads
                })
                .min_by(|a, b| a.1.total_cmp(b.1))
                .map(|(i, _)| i)
                .unwrap_or(0)
        };
        let read_start = if policy == "sequential" {
            works.iter().map(|w: &Work| w.end).fold(0.0, f64::max)
        } else {
            slots[slot]
        };
        let start = read_start.max(*link_free.get(&route).unwrap_or(&0.0));
        let duration = shard.bytes as f64 / bandwidth as f64;
        let end = start + duration;
        slots[slot] = end;
        link_free.insert(route, end);
        works.push(Work { shard, start, end });
    }
    let makespan = works.iter().map(|w| w.end).fold(0.0, f64::max);
    let mut peak_memory = Vec::new();
    for device in input
        .devices
        .iter()
        .filter(|d| d.kind == DeviceKind::Accelerator)
    {
        let mut peak = 0u64;
        let mut peak_ids = Vec::new();
        for work in &works {
            if work.shard.device == device.id {
                peak = peak.saturating_add(work.shard.bytes);
                peak_ids.push(work.shard.id.clone());
            }
        }
        peak_memory.push(MemoryPeak {
            device: device.id.clone(),
            capacity_bytes: device.capacity_bytes,
            peak_bytes: peak,
            shard_ids: peak_ids,
        });
    }
    let host_capacity = input
        .devices
        .iter()
        .filter(|d| d.kind == DeviceKind::Host)
        .map(|d| d.capacity_bytes)
        .sum::<u64>();
    let staging = if policy == "staged" {
        input.shards.iter().map(|s| s.bytes).max().unwrap_or(0)
    } else {
        0
    };
    let host_peak = if policy == "staged" { staging } else { 0 };
    let mut bottlenecks = Vec::new();
    if let Some(source) = input.sources.iter().max_by_key(|s| s.read_bytes_per_second) {
        bottlenecks.push(format!(
            "storage reads are bounded by source bandwidth, including {} at {} bytes/s",
            source.id, source.read_bytes_per_second
        ));
    }
    if input.links.iter().any(|l| {
        works
            .iter()
            .any(|w| w.shard.source == l.from && w.shard.device == l.to)
            && l.bytes_per_second < sources[l.from.as_str()].read_bytes_per_second
    }) {
        bottlenecks.push("at least one transfer link is slower than its storage source".into());
    }
    let transfer_ends = works.iter().map(|w| w.end).collect::<Vec<_>>();
    let critical = works
        .iter()
        .map(|w| {
            w.shard.bytes as f64
                / input
                    .links
                    .iter()
                    .find(|l| l.from == w.shard.source && l.to == w.shard.device)
                    .map(|l| l.bytes_per_second)
                    .unwrap_or(sources[w.shard.source.as_str()].read_bytes_per_second)
                    as f64
        })
        .fold(0.0, f64::max);
    let transfers = works
        .iter()
        .map(|w| Transfer {
            shard_id: w.shard.id.clone(),
            source: w.shard.source.clone(),
            destination: w.shard.device.clone(),
            start_seconds: w.start,
            end_seconds: w.end,
            staging_bytes: if policy == "staged" { w.shard.bytes } else { 0 },
        })
        .collect();
    let mut peaks = peak_memory;
    if host_capacity > 0 || policy == "staged" {
        peaks.push(MemoryPeak {
            device: "host_staging".into(),
            capacity_bytes: host_capacity,
            peak_bytes: host_peak,
            shard_ids: if staging > 0 {
                works
                    .iter()
                    .max_by_key(|w| w.shard.bytes)
                    .map(|w| vec![w.shard.id.clone()])
                    .unwrap_or_default()
            } else {
                Vec::new()
            },
        });
    }
    let feasible = placement_feasible && peaks.iter().all(|p| p.peak_bytes <= p.capacity_bytes);
    let _ = transfer_ends;
    PolicyReport {
        policy: policy.into(),
        feasible,
        makespan_seconds: makespan,
        critical_path_seconds: critical,
        bottlenecks,
        peak_memory: peaks,
        transfers,
    }
}

fn validate(input: &Input) -> Result<(), String> {
    if input.shards.is_empty()
        || input.sources.is_empty()
        || input.devices.is_empty()
        || input.parallel_reads == 0
    {
        return Err(
            "shards, sources, devices, and parallel_reads must be nonempty and positive".into(),
        );
    }
    let mut source_ids = BTreeSet::new();
    for source in &input.sources {
        if source.id.is_empty()
            || source.read_bytes_per_second == 0
            || source.max_parallel_reads == 0
            || !source_ids.insert(&source.id)
        {
            return Err("sources require unique ids and positive bandwidth/read limits".into());
        }
    }
    let mut device_ids = BTreeSet::new();
    for device in &input.devices {
        if device.id.is_empty() || device.capacity_bytes == 0 || !device_ids.insert(&device.id) {
            return Err("devices require unique ids and positive capacities".into());
        }
    }
    let mut shard_ids = BTreeSet::new();
    for shard in &input.shards {
        if shard.id.is_empty() || shard.bytes == 0 || !shard_ids.insert(&shard.id) {
            return Err("shards require unique ids and positive sizes".into());
        }
        if !source_ids.contains(&shard.source) || !device_ids.contains(&shard.device) {
            return Err(format!(
                "shard {} references unknown source or device",
                shard.id
            ));
        }
    }
    for link in &input.links {
        if link.bytes_per_second == 0
            || !source_ids.contains(&link.from)
            || !device_ids.contains(&link.to)
        {
            return Err(
                "links must connect a known source to a known device with positive bandwidth"
                    .into(),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Input {
        Input {
            shards: vec![
                Shard {
                    id: "a".into(),
                    bytes: 60,
                    source: "disk".into(),
                    device: "gpu".into(),
                },
                Shard {
                    id: "b".into(),
                    bytes: 40,
                    source: "disk".into(),
                    device: "gpu".into(),
                },
            ],
            sources: vec![Source {
                id: "disk".into(),
                read_bytes_per_second: 100,
                max_parallel_reads: 2,
            }],
            devices: vec![
                Device {
                    id: "gpu".into(),
                    kind: DeviceKind::Accelerator,
                    capacity_bytes: 100,
                },
                Device {
                    id: "host".into(),
                    kind: DeviceKind::Host,
                    capacity_bytes: 60,
                },
            ],
            links: vec![Link {
                from: "disk".into(),
                to: "gpu".into(),
                bytes_per_second: 100,
            }],
            parallel_reads: 2,
        }
    }
    #[test]
    fn schedules_are_deterministic_and_respect_capacity() {
        let input = sample();
        let one = plan(&input).unwrap();
        let two = plan(&input).unwrap();
        assert_eq!(
            serde_json::to_string(&one).unwrap(),
            serde_json::to_string(&two).unwrap()
        );
        assert!(one.policies.iter().all(|p| p
            .peak_memory
            .iter()
            .all(|m| m.peak_bytes <= m.capacity_bytes)));
        assert!(one.policies[1].makespan_seconds <= one.policies[0].makespan_seconds);
    }
    #[test]
    fn reports_infeasible_placement() {
        let mut input = sample();
        input.devices[0].capacity_bytes = 99;
        assert!(!plan(&input).unwrap().feasible);
    }
}
