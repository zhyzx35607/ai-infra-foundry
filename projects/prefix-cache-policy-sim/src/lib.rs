use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};

pub const VERSION: u32 = 1;
const MAX_RECORDS: usize = 1_000_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    pub tenant: String,
    pub prefix: Vec<u32>,
    pub arrival_ms: u64,
    pub weight: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Lru,
    Frequency,
    QuotaAware,
}

impl Policy {
    pub fn all() -> [Policy; 3] {
        [Policy::Lru, Policy::Frequency, Policy::QuotaAware]
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct TenantMetrics {
    pub requests: u64,
    pub hits: u64,
    pub saved_tokens: u64,
    pub evictions: u64,
    pub occupancy_tokens: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Report {
    pub version: u32,
    pub policy: Policy,
    pub capacity_tokens: u64,
    pub capacity_nodes: usize,
    pub requests: u64,
    pub hits: u64,
    pub hit_rate_ppm: u64,
    pub saved_tokens: u64,
    pub evictions: u64,
    pub occupancy_tokens: u64,
    pub occupancy_nodes: usize,
    pub peak_tokens: u64,
    pub peak_nodes: usize,
    pub fairness_ppm: u64,
    pub tenants: BTreeMap<String, TenantMetrics>,
}

#[derive(Clone, Debug)]
struct TenantState {
    metrics: TenantMetrics,
    owned_nodes: BTreeSet<usize>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub capacity_tokens: u64,
    pub capacity_nodes: usize,
    #[serde(default)]
    pub quotas: BTreeMap<String, u64>,
}

#[derive(Clone, Debug)]
struct Node {
    active: bool,
    parent: Option<usize>,
    token: u32,
    children: BTreeMap<u32, usize>,
    owners: BTreeSet<String>,
    last: u64,
    frequency: u64,
}

pub fn read_trace<R: BufRead>(reader: R) -> Result<Vec<Request>, String> {
    let mut rows = Vec::new();
    let mut prev = 0;
    for (line_no, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        if rows.len() >= MAX_RECORDS {
            return Err("trace exceeds record limit".into());
        }
        let row: Request =
            serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", line_no + 1))?;
        validate(&row).map_err(|e| format!("line {}: {e}", line_no + 1))?;
        if !rows.is_empty() && row.arrival_ms < prev {
            return Err(format!("arrival times decrease on line {}", line_no + 1));
        }
        prev = row.arrival_ms;
        rows.push(row);
    }
    Ok(rows)
}

pub fn write_trace<W: Write>(writer: &mut W, rows: &[Request]) -> Result<(), String> {
    for row in rows {
        serde_json::to_writer(&mut *writer, row).map_err(|e| e.to_string())?;
        writer.write_all(b"\n").map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn validate(row: &Request) -> Result<(), String> {
    if row.version != VERSION
        || row.tenant.is_empty()
        || row.tenant.len() > 128
        || row.prefix.is_empty()
        || row.prefix.len() > 4096
        || row.weight == 0
    {
        return Err("invalid request".into());
    }
    Ok(())
}

fn path(nodes: &[Node], mut id: usize) -> Vec<usize> {
    let mut result = Vec::new();
    while let Some(parent) = nodes[id].parent {
        result.push(id);
        id = parent;
    }
    result.reverse();
    result
}

fn remove_leaf(nodes: &mut [Node], id: usize, owners: &mut BTreeMap<String, u64>) {
    let token = nodes[id].token;
    let parent = nodes[id]
        .parent
        .expect("only non-root trie nodes can be evicted");
    for owner in nodes[id].owners.iter() {
        *owners.entry(owner.clone()).or_default() -= 1;
    }
    nodes[parent].children.remove(&token);
    nodes[id].active = false;
    nodes[id].owners.clear();
}

pub fn simulate(rows: &[Request], config: &Config, policy: Policy) -> Result<Report, String> {
    if config.capacity_tokens == 0 || config.capacity_nodes == 0 {
        return Err("token and node capacities must be positive".into());
    }
    if rows.len() > MAX_RECORDS {
        return Err("trace exceeds record limit".into());
    }
    let mut nodes = vec![Node {
        active: true,
        parent: None,
        token: 0,
        children: BTreeMap::new(),
        owners: BTreeSet::new(),
        last: 0,
        frequency: 0,
    }];
    let mut owner_counts = BTreeMap::<String, u64>::new();
    let mut tenants = BTreeMap::<String, TenantState>::new();
    let (mut hits, mut saved, mut evictions, mut peak_tokens, mut peak_nodes) =
        (0u64, 0u64, 0u64, 0u64, 1usize);
    for (seq, row) in rows.iter().enumerate() {
        validate(row).map_err(|e| format!("request {seq}: {e}"))?;
        tenants
            .entry(row.tenant.clone())
            .or_insert_with(|| TenantState {
                metrics: TenantMetrics::default(),
                owned_nodes: BTreeSet::new(),
            })
            .metrics
            .requests += 1;
        let mut cursor = 0usize;
        let mut matched = 0usize;
        for token in &row.prefix {
            if let Some(next) = nodes[cursor].children.get(token) {
                if !nodes[*next].active {
                    return Err("inactive trie node is reachable".into());
                }
                cursor = *next;
                matched += 1;
            } else {
                break;
            }
        }
        if matched == row.prefix.len() {
            hits += 1;
            let metrics = &mut tenants.get_mut(&row.tenant).expect("tenant exists").metrics;
            metrics.hits += 1;
            metrics.saved_tokens += matched as u64;
            saved += matched as u64;
            for id in path(&nodes, cursor) {
                nodes[id].last = seq as u64;
                nodes[id].frequency = nodes[id].frequency.saturating_add(1);
            }
        }
        let quota = config.quotas.get(&row.tenant).copied().unwrap_or(0);
        let missing = row.prefix.len() - matched;
        let current_owned = owner_counts.get(&row.tenant).copied().unwrap_or(0);
        let admit = match policy {
            Policy::Lru => true,
            Policy::Frequency => rows[seq + 1..].iter().any(|future| {
                future.tenant == row.tenant && future.prefix.starts_with(&row.prefix)
            }),
            Policy::QuotaAware => current_owned.min(quota).saturating_add(missing as u64) <= quota,
        };
        let mut matched_path = path(&nodes, cursor);
        if !admit {
            continue;
        }
        if missing == 0 {
            continue;
        }
        if missing as u64 > config.capacity_tokens || missing + 1 > config.capacity_nodes {
            continue;
        }
        while nodes.iter().filter(|node| node.active).count() + missing > config.capacity_nodes
            || nodes
                .iter()
                .filter(|node| node.active)
                .count()
                .saturating_sub(1) as u64
                + missing as u64
                > config.capacity_tokens
        {
            let mut candidates: Vec<usize> = (1..nodes.len())
                .filter(|id| nodes[*id].active)
                .filter(|id| nodes[*id].children.is_empty())
                .collect();
            if policy == Policy::QuotaAware
                && owner_counts.get(&row.tenant).copied().unwrap_or(0) as usize + missing
                    > quota as usize
            {
                candidates.retain(|id| nodes[*id].owners.contains(&row.tenant));
            }
            if candidates.is_empty() {
                break;
            }
            let victim = candidates
                .into_iter()
                .min_by(|a, b| {
                    if policy == Policy::QuotaAware {
                        let over_quota = |id: &usize| {
                            nodes[*id].owners.iter().any(|owner| {
                                owner_counts.get(owner).copied().unwrap_or(0)
                                    > config.quotas.get(owner).copied().unwrap_or(0)
                            })
                        };
                        return over_quota(b)
                            .cmp(&over_quota(a))
                            .then_with(|| nodes[*a].last.cmp(&nodes[*b].last))
                            .then_with(|| a.cmp(b));
                    }
                    let score = |id: &usize| match policy {
                        Policy::Frequency => (nodes[*id].frequency, nodes[*id].last),
                        _ => (0, nodes[*id].last),
                    };
                    score(a).cmp(&score(b)).then_with(|| a.cmp(b))
                })
                .unwrap();
            let removed_owners: Vec<String> = nodes[victim].owners.iter().cloned().collect();
            remove_leaf(&mut nodes, victim, &mut owner_counts);
            for state in tenants.values_mut() {
                state.owned_nodes.remove(&victim);
            }
            for owner in removed_owners {
                tenants
                    .entry(owner)
                    .or_insert_with(|| TenantState {
                        metrics: TenantMetrics::default(),
                        owned_nodes: BTreeSet::new(),
                    })
                    .metrics
                    .evictions += 1;
            }
            evictions += 1;
            matched_path.retain(|id| nodes[*id].active);
        }
        if nodes.iter().filter(|node| node.active).count() + missing > config.capacity_nodes
            || nodes
                .iter()
                .filter(|node| node.active)
                .count()
                .saturating_sub(1) as u64
                + missing as u64
                > config.capacity_tokens
        {
            continue;
        }
        for id in matched_path.iter().copied() {
            if nodes[id].owners.insert(row.tenant.clone()) {
                tenants
                    .get_mut(&row.tenant)
                    .expect("tenant exists")
                    .owned_nodes
                    .insert(id);
                *owner_counts.entry(row.tenant.clone()).or_default() += 1;
            }
        }
        cursor = 0;
        for token in &row.prefix {
            let child = nodes[cursor].children.get(token).copied();
            cursor = if let Some(id) = child {
                id
            } else {
                let id = nodes
                    .iter()
                    .position(|node| !node.active)
                    .unwrap_or(nodes.len());
                let node = Node {
                    active: true,
                    parent: Some(cursor),
                    token: *token,
                    children: BTreeMap::new(),
                    owners: BTreeSet::new(),
                    last: seq as u64,
                    frequency: 1,
                };
                if id == nodes.len() {
                    nodes.push(node);
                } else {
                    nodes[id] = node;
                }
                nodes[cursor].children.insert(*token, id);
                id
            };
            if nodes[cursor].owners.insert(row.tenant.clone()) {
                tenants
                    .get_mut(&row.tenant)
                    .expect("tenant exists")
                    .owned_nodes
                    .insert(cursor);
                *owner_counts.entry(row.tenant.clone()).or_default() += 1;
            }
            nodes[cursor].last = seq as u64;
        }
        let active_nodes = nodes.iter().filter(|node| node.active).count();
        peak_nodes = peak_nodes.max(active_nodes);
        peak_tokens = peak_tokens.max(active_nodes.saturating_sub(1) as u64);
    }
    let tenant_metrics: BTreeMap<String, TenantMetrics> = tenants
        .into_iter()
        .map(|(name, state)| {
            let mut metrics = state.metrics;
            metrics.occupancy_tokens = state
                .owned_nodes
                .iter()
                .filter(|id| nodes[**id].active)
                .count() as u64;
            (name, metrics)
        })
        .collect();
    let occupancy_nodes = nodes.iter().filter(|node| node.active).count();
    let total = rows.len() as u64;
    let fairness = fairness(&tenant_metrics);
    Ok(Report {
        version: VERSION,
        policy,
        capacity_tokens: config.capacity_tokens,
        capacity_nodes: config.capacity_nodes,
        requests: total,
        hits,
        hit_rate_ppm: hits
            .saturating_mul(1_000_000)
            .checked_div(total)
            .unwrap_or(0),
        saved_tokens: saved,
        evictions,
        occupancy_tokens: occupancy_nodes.saturating_sub(1) as u64,
        occupancy_nodes,
        peak_tokens,
        peak_nodes,
        fairness_ppm: fairness,
        tenants: tenant_metrics,
    })
}

fn fairness(tenants: &BTreeMap<String, TenantMetrics>) -> u64 {
    let rates: Vec<u64> = tenants
        .values()
        .filter(|t| t.requests > 0)
        .map(|t| t.hits.saturating_mul(1_000_000) / t.requests)
        .collect();
    if rates.is_empty() {
        return 1_000_000;
    }
    let sum: u128 = rates.iter().map(|x| *x as u128).sum();
    let squares: u128 = rates.iter().map(|x| (*x as u128) * (*x as u128)).sum();
    ((sum * sum * 1_000_000) / (rates.len() as u128 * squares.max(1))).min(1_000_000) as u64
}

#[derive(Clone, Debug)]
pub struct Generator {
    pub seed: u64,
    pub requests: usize,
    pub tenants: usize,
    pub prefixes: usize,
    pub max_tokens: usize,
    pub skew_percent: u8,
}
pub fn generate(g: &Generator) -> Result<Vec<Request>, String> {
    if g.requests == 0
        || g.requests > MAX_RECORDS
        || g.tenants == 0
        || g.prefixes == 0
        || g.max_tokens == 0
        || g.skew_percent > 100
    {
        return Err("generator bounds must be positive and request count bounded".into());
    }
    let mut state = g.seed.max(1);
    let mut rows = Vec::with_capacity(g.requests);
    for i in 0..g.requests {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let tenant = if state % 100 < u64::from(g.skew_percent) {
            0
        } else {
            (state >> 8) % g.tenants as u64
        };
        let hot = (state >> 16) % g.prefixes as u64;
        let length = 1 + (state >> 32) % g.max_tokens as u64;
        rows.push(Request {
            version: VERSION,
            tenant: format!("tenant-{tenant}"),
            prefix: (0..length)
                .map(|j| ((hot + j) % g.prefixes as u64) as u32)
                .collect(),
            arrival_ms: i as u64,
            weight: 1 + (state >> 40) % 4,
        });
    }
    Ok(rows)
}
