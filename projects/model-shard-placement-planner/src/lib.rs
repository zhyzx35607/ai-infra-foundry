use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_DEVICES: usize = 128;
pub const MAX_SHARDS: usize = 1024;
pub const MAX_LINKS: usize = 4096;
pub const MAX_BYTES: u64 = 1_u64 << 60;
pub const MAX_SEARCH_NODES: usize = 2_000_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub devices: Vec<Device>,
    pub links: Vec<Link>,
    pub shards: Vec<Shard>,
    #[serde(default)]
    pub constraints: Constraints,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub id: String,
    pub memory_bytes: u64,
    #[serde(default)]
    pub reserved_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub a: String,
    pub b: String,
    pub bandwidth_bytes_per_second: u64,
    #[serde(default)]
    pub latency_micros: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Shard {
    pub id: String,
    pub size_bytes: u64,
    #[serde(default = "one")]
    pub replicas: usize,
    #[serde(default)]
    pub communicate_bytes_per_second: u64,
    #[serde(default)]
    pub allowed_devices: Vec<String>,
}
fn one() -> usize {
    1
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Constraints {
    #[serde(default)]
    pub connected_replicas: bool,
    #[serde(default)]
    pub min_free_bytes: u64,
    #[serde(default)]
    pub colocate: Vec<Vec<String>>,
    #[serde(default)]
    pub separate: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceUse {
    pub device: String,
    pub used_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Placement {
    pub shard: String,
    pub devices: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StrategyResult {
    pub strategy: String,
    pub feasible: bool,
    pub placements: Vec<Placement>,
    pub devices: Vec<DeviceUse>,
    pub estimated_communication_cost: u128,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Comparison {
    pub strategies: Vec<StrategyResult>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannerError(pub String);
impl std::fmt::Display for PlannerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PlannerError {}
fn err(s: impl Into<String>) -> PlannerError {
    PlannerError(s.into())
}

pub fn validate(input: &Input) -> Result<(), PlannerError> {
    if input.devices.is_empty() || input.devices.len() > MAX_DEVICES {
        return Err(err(format!(
            "devices must contain 1..={MAX_DEVICES} entries"
        )));
    }
    if input.shards.is_empty() || input.shards.len() > MAX_SHARDS {
        return Err(err(format!("shards must contain 1..={MAX_SHARDS} entries")));
    }
    if input.links.len() > MAX_LINKS {
        return Err(err(format!("links exceed {MAX_LINKS}")));
    }
    let mut devices = BTreeMap::new();
    for d in &input.devices {
        check_id(&d.id)?;
        if devices.insert(d.id.as_str(), d).is_some() {
            return Err(err(format!("duplicate device {}", d.id)));
        }
        if d.memory_bytes == 0 || d.memory_bytes > MAX_BYTES || d.reserved_bytes >= d.memory_bytes {
            return Err(err(format!(
                "device {} memory must be positive and reservation below capacity",
                d.id
            )));
        }
        if d.reserved_bytes
            .checked_add(input.constraints.min_free_bytes)
            .filter(|v| *v < d.memory_bytes)
            .is_none()
        {
            return Err(err(format!(
                "device {} has no usable memory after reserve and headroom",
                d.id
            )));
        }
    }
    let mut links = BTreeSet::new();
    for l in &input.links {
        if l.a == l.b || !devices.contains_key(l.a.as_str()) || !devices.contains_key(l.b.as_str())
        {
            return Err(err("link endpoints must be distinct known devices"));
        }
        let edge = if l.a < l.b {
            (&l.a, &l.b)
        } else {
            (&l.b, &l.a)
        };
        if !links.insert(edge) {
            return Err(err(format!("duplicate link {}-{}", l.a, l.b)));
        }
        if l.bandwidth_bytes_per_second == 0 || l.bandwidth_bytes_per_second > MAX_BYTES {
            return Err(err("link bandwidth must be in 1..=MAX_BYTES"));
        }
        if l.latency_micros > MAX_BYTES {
            return Err(err("link latency exceeds MAX_BYTES"));
        }
    }
    let mut shards = BTreeMap::new();
    let mut total = 0_u64;
    for s in &input.shards {
        check_id(&s.id)?;
        if shards.insert(s.id.as_str(), s).is_some() {
            return Err(err(format!("duplicate shard {}", s.id)));
        }
        if s.size_bytes == 0
            || s.size_bytes > MAX_BYTES
            || s.replicas == 0
            || s.replicas > input.devices.len()
        {
            return Err(err(format!(
                "shard {} has invalid size or replica count",
                s.id
            )));
        }
        if s.communicate_bytes_per_second > MAX_BYTES {
            return Err(err(format!("shard {} communication rate exceeds MAX_BYTES", s.id)));
        }
        total = total
            .checked_add(
                s.size_bytes
                    .checked_mul(s.replicas as u64)
                    .ok_or_else(|| err("replicated shard size overflow"))?,
            )
            .ok_or_else(|| err("total replicated shard size overflow"))?;
        if total > MAX_BYTES {
            return Err(err(format!(
                "total replicated size exceeds {MAX_BYTES} bytes"
            )));
        }
        let mut allowed = BTreeSet::new();
        for id in &s.allowed_devices {
            if !devices.contains_key(id.as_str()) || !allowed.insert(id) {
                return Err(err(format!(
                    "shard {} has unknown or duplicate allowed device",
                    s.id
                )));
            }
        }
        if !s.allowed_devices.is_empty() && s.allowed_devices.len() < s.replicas {
            return Err(err(format!(
                "shard {} has fewer allowed devices than replicas",
                s.id
            )));
        }
    }
    for group in input
        .constraints
        .colocate
        .iter()
        .chain(input.constraints.separate.iter())
    {
        if group.len() < 2 {
            return Err(err("placement groups need at least two shard ids"));
        }
        let mut seen = BTreeSet::new();
        for id in group {
            if !shards.contains_key(id.as_str()) || !seen.insert(id) {
                return Err(err(format!(
                    "placement group contains unknown or repeated shard {id}"
                )));
            }
        }
    }
    Ok(())
}
fn check_id(id: &str) -> Result<(), PlannerError> {
    if id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
        Err(err(
            "ids must be nonempty, at most 128 bytes, and contain no control characters",
        ))
    } else {
        Ok(())
    }
}

pub fn compare(input: &Input) -> Result<Comparison, PlannerError> {
    validate(input)?;
    Ok(Comparison {
        strategies: ["balanced", "bandwidth", "affinity"]
            .iter()
            .map(|s| solve(input, s))
            .collect(),
    })
}

fn solve(input: &Input, strategy: &str) -> StrategyResult {
    let mut order = (0..input.shards.len()).collect::<Vec<_>>();
    order.sort_by(|a, b| {
        input.shards[*b]
            .size_bytes
            .cmp(&input.shards[*a].size_bytes)
            .then_with(|| input.shards[*b].replicas.cmp(&input.shards[*a].replicas))
            .then_with(|| input.shards[*a].id.cmp(&input.shards[*b].id))
    });
    let caps = input
        .devices
        .iter()
        .map(|d| d.memory_bytes - d.reserved_bytes - input.constraints.min_free_bytes)
        .collect::<Vec<_>>();
    let mut used = vec![0_u64; input.devices.len()];
    let mut assignments = vec![Vec::<usize>::new(); input.shards.len()];
    let mut nodes = 0;
    let ok = search(
        input,
        strategy,
        &order,
        0,
        &caps,
        &mut used,
        &mut assignments,
        &mut nodes,
    );
    if ok {
        let placements = input
            .shards
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let mut ids = assignments[i]
                    .iter()
                    .map(|d| input.devices[*d].id.clone())
                    .collect::<Vec<_>>();
                ids.sort();
                Placement {
                    shard: s.id.clone(),
                    devices: ids,
                }
            })
            .collect();
        StrategyResult {
            strategy: strategy.into(),
            feasible: true,
            placements,
            devices: input
                .devices
                .iter()
                .enumerate()
                .map(|(i, d)| DeviceUse {
                    device: d.id.clone(),
                    used_bytes: used[i],
                    available_bytes: caps[i],
                })
                .collect(),
            estimated_communication_cost: communication_cost(input, &assignments),
            diagnostics: Vec::new(),
        }
    } else {
        let diagnostics = diagnose(input, &caps);
        StrategyResult {
            strategy: strategy.into(),
            feasible: false,
            placements: Vec::new(),
            devices: input
                .devices
                .iter()
                .enumerate()
                .map(|(i, d)| DeviceUse {
                    device: d.id.clone(),
                    used_bytes: used[i],
                    available_bytes: caps[i],
                })
                .collect(),
            estimated_communication_cost: 0,
            diagnostics,
        }
    }
}

// The recursive search carries the fixed problem plus mutable branch state.
#[allow(clippy::too_many_arguments)]
fn search(
    input: &Input,
    strategy: &str,
    order: &[usize],
    pos: usize,
    caps: &[u64],
    used: &mut [u64],
    assignments: &mut [Vec<usize>],
    nodes: &mut usize,
) -> bool {
    *nodes += 1;
    if *nodes > MAX_SEARCH_NODES {
        return false;
    }
    if pos == order.len() {
        return true;
    }
    let si = order[pos];
    let s = &input.shards[si];
    let mut candidates = (0..input.devices.len())
        .filter(|d| {
            s.allowed_devices.is_empty() || s.allowed_devices.contains(&input.devices[*d].id)
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|a, b| {
        let score = |d: usize| -> (u128, u128, String) {
            let comm = affinity_penalty(input, si, d, assignments);
            let load = ((used[d] as u128 + s.size_bytes as u128) * 1_000_000) / (caps[d] as u128);
            let tie = input.devices[d].id.clone();
            match strategy {
                "bandwidth" => (comm, load, tie),
                "affinity" => (comm.saturating_mul(1024) + load, load, tie),
                _ => (load, comm, tie),
            }
        };
        score(*a).cmp(&score(*b))
    });
    let mut chosen = Vec::new();
    #[allow(clippy::too_many_arguments)]
    fn choose(
        input: &Input,
        strategy: &str,
        si: usize,
        need: usize,
        start: usize,
        candidates: &[usize],
        chosen: &mut Vec<usize>,
        order: &[usize],
        pos: usize,
        caps: &[u64],
        used: &mut [u64],
        assignments: &mut [Vec<usize>],
        nodes: &mut usize,
    ) -> bool {
        if chosen.len() == need {
            if !constraints_hold(input, si, chosen, assignments) {
                return false;
            }
            for &d in chosen.iter() {
                used[d] += input.shards[si].size_bytes;
            }
            assignments[si] = chosen.to_vec();
            if search(
                input,
                strategy,
                order,
                pos + 1,
                caps,
                used,
                assignments,
                nodes,
            ) {
                return true;
            }
            for &d in chosen.iter() {
                used[d] -= input.shards[si].size_bytes;
            }
            assignments[si].clear();
            return false;
        }
        let remaining = need - chosen.len();
        for idx in start..candidates.len() {
            if candidates.len() - idx < remaining {
                break;
            }
            let d = candidates[idx];
            if used[d]
                .checked_add(input.shards[si].size_bytes)
                .filter(|n| *n <= caps[d])
                .is_none()
            {
                continue;
            }
            chosen.push(d);
            if choose(
                input,
                strategy,
                si,
                need,
                idx + 1,
                candidates,
                chosen,
                order,
                pos,
                caps,
                used,
                assignments,
                nodes,
            ) {
                return true;
            }
            chosen.pop();
            if *nodes > MAX_SEARCH_NODES {
                return false;
            }
        }
        false
    }
    choose(
        input,
        strategy,
        si,
        s.replicas,
        0,
        &candidates,
        &mut chosen,
        order,
        pos,
        caps,
        used,
        assignments,
        nodes,
    )
}

fn constraints_hold(
    input: &Input,
    si: usize,
    chosen: &[usize],
    assignments: &[Vec<usize>],
) -> bool {
    let id = &input.shards[si].id;
    for g in &input.constraints.colocate {
        if g.contains(id) {
            for other in g {
                if other != id {
                    let assigned =
                        &assignments[input.shards.iter().position(|s| &s.id == other).unwrap()];
                    if !assigned.is_empty()
                        && (assigned.len() != chosen.len()
                            || assigned.iter().any(|device| !chosen.contains(device)))
                    {
                        return false;
                    }
                }
            }
        }
    }
    for g in &input.constraints.separate {
        if g.contains(id) {
            for other in g {
                if other != id {
                    let assigned =
                        &assignments[input.shards.iter().position(|s| &s.id == other).unwrap()];
                    if assigned.iter().any(|d| chosen.contains(d)) {
                        return false;
                    }
                }
            }
        }
    }
    !input.constraints.connected_replicas
        || chosen.iter().all(|device| {
            chosen
                .iter()
                .all(|other| path_cost(input, *device, *other) < u128::MAX / 4)
        })
}

fn affinity_penalty(input: &Input, si: usize, d: usize, assignments: &[Vec<usize>]) -> u128 {
    let mut total = 0_u128;
    let rate = input.shards[si].communicate_bytes_per_second as u128;
    for (i, placed) in assignments.iter().enumerate() {
        if placed.is_empty() {
            continue;
        }
        let edge = path_cost(input, d, placed[0]);
        let traffic = rate.max(input.shards[i].communicate_bytes_per_second as u128);
        total = total.saturating_add(traffic.saturating_mul(edge));
    }
    total
}
fn path_cost(input: &Input, src: usize, dst: usize) -> u128 {
    if src == dst {
        return 0;
    }
    let n = input.devices.len();
    let indices = input.devices.iter().enumerate()
        .map(|(index, device)| (device.id.as_str(), index))
        .collect::<BTreeMap<_, _>>();
    let mut dist = vec![u128::MAX; n];
    let mut done = vec![false; n];
    dist[src] = 0;
    for _ in 0..n {
        let u = (0..n).filter(|i| !done[*i]).min_by_key(|i| dist[*i]);
        let Some(u) = u else { break };
        if dist[u] == u128::MAX {
            return u128::MAX / 4;
        }
        if u == dst {
            return dist[u];
        }
        done[u] = true;
        for l in &input.links {
            let v = if indices.get(l.a.as_str()) == Some(&u) {
                indices.get(l.b.as_str()).copied()
            } else if indices.get(l.b.as_str()) == Some(&u) {
                indices.get(l.a.as_str()).copied()
            } else {
                None
            };
            if let Some(v) = v {
                let cost = 1_000_000_000_000_u128 / (l.bandwidth_bytes_per_second as u128)
                    + l.latency_micros as u128;
                dist[v] = dist[v].min(dist[u].saturating_add(cost));
            }
        }
    }
    u128::MAX / 4
}
fn communication_cost(input: &Input, assignments: &[Vec<usize>]) -> u128 {
    let mut total = 0_u128;
    for (i, s) in input.shards.iter().enumerate() {
        if assignments[i].len() > 1 {
            let mut longest = 0;
            for a in 0..assignments[i].len() {
                for b in a + 1..assignments[i].len() {
                    longest = longest.max(path_cost(input, assignments[i][a], assignments[i][b]));
                }
            }
            total = total
                .saturating_add((s.communicate_bytes_per_second as u128).saturating_mul(longest));
        }
        for j in i + 1..input.shards.len() {
            if assignments[i].is_empty() || assignments[j].is_empty() {
                continue;
            }
            let distance = path_cost(input, assignments[i][0], assignments[j][0]);
            let traffic =
                s.communicate_bytes_per_second
                    .max(input.shards[j].communicate_bytes_per_second) as u128;
            total = total.saturating_add(traffic.saturating_mul(distance));
        }
    }
    total
}
fn diagnose(input: &Input, caps: &[u64]) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for s in &input.shards {
        let eligible = (0..input.devices.len())
            .filter(|d| {
                s.allowed_devices.is_empty() || s.allowed_devices.contains(&input.devices[*d].id)
            })
            .collect::<Vec<_>>();
        if eligible.len() < s.replicas {
            out.push(Diagnostic {
                kind: "replication".into(),
                message: format!(
                    "shard {} needs {} replicas but only {} devices are allowed",
                    s.id,
                    s.replicas,
                    eligible.len()
                ),
            });
            continue;
        }
        let total = eligible.iter().fold(0_u128, |a, d| a.saturating_add(caps[*d] as u128));
        if eligible
            .iter()
            .filter(|d| caps[**d] >= s.size_bytes)
            .count()
            < s.replicas
        {
            out.push(Diagnostic{kind:"capacity".into(),message:format!("shard {} needs {} copies of {} bytes; fewer than {} eligible devices can fit one copy",s.id,s.replicas,s.size_bytes,s.replicas)});
        } else if total < (s.size_bytes as u128) * (s.replicas as u128) {
            out.push(Diagnostic {
                kind: "capacity".into(),
                message: format!(
                    "shard {} replicated size exceeds aggregate eligible device capacity",
                    s.id
                ),
            });
        }
    }
    if out.is_empty() && input.constraints.connected_replicas {
        out.push(Diagnostic{kind:"topology".into(),message:"replica placements require devices in the same connected topology component; add links or relax the connected-replica constraint".into()});
    }
    if out.is_empty() {
        for group in &input.constraints.separate {
            if group.iter().map(|id| input.shards.iter().find(|s| &s.id == id).unwrap().replicas).sum::<usize>() > input.devices.len() {
                out.push(Diagnostic {
                    kind: "replication".into(),
                    message: format!("separate group {:?} requires more distinct device placements than the {} available devices", group, input.devices.len()),
                });
            }
        }
    }
    if out.is_empty() {
        out.push(Diagnostic{kind:"constraints".into(),message:"combined capacity, allowed-device, replica, or placement-group constraints have no feasible assignment".into()});
    }
    out
}
