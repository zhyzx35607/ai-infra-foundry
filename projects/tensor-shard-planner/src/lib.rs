use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Tensor {
    pub name: String,
    pub dimensions: Vec<u64>,
    pub element_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Device {
    pub id: String,
    pub memory_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Link {
    pub from: String,
    pub to: String,
    pub bandwidth_bytes_per_sec: f64,
    #[serde(default)]
    pub latency_sec: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Topology {
    pub links: Vec<Link>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    RowParallel,
    ColumnParallel,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ParallelLayout {
    pub kind: LayoutKind,
    pub dimension: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Scenario {
    pub tensor: Tensor,
    pub devices: Vec<Device>,
    pub topology: Topology,
    pub layouts: Vec<ParallelLayout>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Shard {
    pub device: String,
    pub dimensions: Vec<u64>,
    pub elements: u64,
    pub memory_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Communication {
    pub collective: String,
    pub bytes_per_device: u64,
    pub total_bytes_sent: u64,
    pub estimated_time_sec: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub layout: ParallelLayout,
    pub feasible: bool,
    pub reason: Option<String>,
    pub shards: Vec<Shard>,
    pub communication: Option<Communication>,
    pub total_memory_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlanOutput {
    pub schema_version: u32,
    pub plans: Vec<Plan>,
}

#[derive(Debug)]
pub enum PlannerError {
    Invalid(String),
    Overflow,
}
impl std::fmt::Display for PlannerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "invalid scenario: {s}"),
            Self::Overflow => write!(f, "tensor size overflow"),
        }
    }
}
impl std::error::Error for PlannerError {}

impl Scenario {
    pub fn plan(&self) -> Result<PlanOutput, PlannerError> {
        self.validate()?;
        let mut plans = Vec::new();
        for layout in &self.layouts {
            plans.push(self.plan_layout(layout)?);
        }
        plans.sort_by(|a, b| {
            b.feasible
                .cmp(&a.feasible)
                .then_with(|| {
                    a.communication
                        .as_ref()
                        .map_or(f64::INFINITY, |c| c.estimated_time_sec)
                        .total_cmp(
                            &b.communication
                                .as_ref()
                                .map_or(f64::INFINITY, |c| c.estimated_time_sec),
                        )
                })
                .then_with(|| a.layout.kind.cmp(&b.layout.kind))
                .then_with(|| a.layout.dimension.cmp(&b.layout.dimension))
        });
        Ok(PlanOutput {
            schema_version: 1,
            plans,
        })
    }

    fn validate(&self) -> Result<(), PlannerError> {
        let dims = &self.tensor.dimensions;
        if self.tensor.name.is_empty()
            || dims.is_empty()
            || dims.contains(&0)
            || self.tensor.element_bytes == 0
        {
            return Err(PlannerError::Invalid(
                "tensor name, dimensions, and element size must be nonzero".into(),
            ));
        }
        self.tensor.elements()?;
        if self.devices.is_empty() {
            return Err(PlannerError::Invalid(
                "at least one device is required".into(),
            ));
        }
        let mut ids = BTreeSet::new();
        for d in &self.devices {
            if d.id.is_empty() || d.memory_bytes == 0 || !ids.insert(&d.id) {
                return Err(PlannerError::Invalid(
                    "device IDs must be unique and memory capacity positive".into(),
                ));
            }
        }
        if self.layouts.is_empty() {
            return Err(PlannerError::Invalid(
                "at least one layout is required".into(),
            ));
        }
        for l in &self.layouts {
            if l.dimension >= dims.len() {
                return Err(PlannerError::Invalid(format!(
                    "layout dimension {} is out of range",
                    l.dimension
                )));
            }
        }
        for link in &self.topology.links {
            if link.from == link.to
                || !ids.contains(&link.from)
                || !ids.contains(&link.to)
                || !link.bandwidth_bytes_per_sec.is_finite()
                || link.bandwidth_bytes_per_sec <= 0.0
                || !link.latency_sec.is_finite()
                || link.latency_sec < 0.0
            {
                return Err(PlannerError::Invalid("topology links must join declared devices with positive bandwidth and nonnegative latency".into()));
            }
        }
        Ok(())
    }

    fn plan_layout(&self, layout: &ParallelLayout) -> Result<Plan, PlannerError> {
        let shards = self.shards(layout)?;
        let total_memory_bytes = shards.iter().try_fold(0u64, |sum, s| {
            sum.checked_add(s.memory_bytes)
                .ok_or(PlannerError::Overflow)
        })?;
        let overloaded: Vec<_> = shards
            .iter()
            .filter(|s| {
                s.memory_bytes
                    > self
                        .devices
                        .iter()
                        .find(|d| d.id == s.device)
                        .unwrap()
                        .memory_bytes
            })
            .collect();
        let (communication, reason) = if !overloaded.is_empty() {
            let names = overloaded
                .iter()
                .map(|s| format!("{} requires {} bytes", s.device, s.memory_bytes))
                .collect::<Vec<_>>()
                .join(", ");
            (
                None,
                Some(format!("device memory capacity exceeded: {names}")),
            )
        } else {
            match self.communication(layout) {
                Ok(c) => (Some(c), None),
                Err(e) => (None, Some(e.to_string())),
            }
        };
        Ok(Plan {
            layout: layout.clone(),
            feasible: reason.is_none(),
            reason,
            shards,
            communication,
            total_memory_bytes,
        })
    }

    fn shards(&self, layout: &ParallelLayout) -> Result<Vec<Shard>, PlannerError> {
        let count = self.devices.len() as u64;
        let dim = self.tensor.dimensions[layout.dimension];
        let base = dim / count;
        let remainder = dim % count;
        self.devices
            .iter()
            .enumerate()
            .map(|(i, device)| {
                let mut dimensions = self.tensor.dimensions.clone();
                dimensions[layout.dimension] = base + u64::from((i as u64) < remainder);
                let elements = dimensions
                    .iter()
                    .try_fold(1u64, |n, &d| n.checked_mul(d).ok_or(PlannerError::Overflow))?;
                let memory_bytes = elements
                    .checked_mul(self.tensor.element_bytes)
                    .ok_or(PlannerError::Overflow)?;
                Ok(Shard {
                    device: device.id.clone(),
                    dimensions,
                    elements,
                    memory_bytes,
                })
            })
            .collect()
    }

    fn communication(&self, layout: &ParallelLayout) -> Result<Communication, PlannerError> {
        let n = self.devices.len() as u64;
        let shard_sizes: Vec<u64> = self
            .shards(layout)?
            .iter()
            .map(|s| s.memory_bytes)
            .collect();
        let collective_bytes = shard_sizes.iter().try_fold(0u64, |sum, bytes| {
            let rounds = n.saturating_sub(1);
            let multiplier = match layout.kind {
                LayoutKind::RowParallel => 2,
                LayoutKind::ColumnParallel => 1,
            };
            sum.checked_add(
                bytes
                    .checked_mul(rounds)
                    .and_then(|volume| volume.checked_mul(multiplier))
                    .ok_or(PlannerError::Overflow)?,
            )
            .ok_or(PlannerError::Overflow)
        })?;
        let total_bytes_sent = collective_bytes;
        let mut estimated_time_sec: f64 = 0.0;
        for a in &self.devices {
            for b in &self.devices {
                if a.id == b.id {
                    continue;
                }
                let route = self.route(&a.id, &b.id)?;
                let bytes = shard_sizes[self
                    .devices
                    .iter()
                    .position(|device| device.id == a.id)
                    .unwrap()];
                let mut cost = 0.0;
                for link in route {
                    cost += link.latency_sec + (bytes as f64 / link.bandwidth_bytes_per_sec);
                }
                estimated_time_sec = estimated_time_sec.max(cost);
            }
        }
        Ok(Communication {
            collective: match layout.kind {
                LayoutKind::RowParallel => "all_reduce",
                LayoutKind::ColumnParallel => "all_gather",
            }
            .into(),
            bytes_per_device: collective_bytes.checked_div(n).unwrap_or(0),
            total_bytes_sent,
            estimated_time_sec,
        })
    }

    fn route(&self, from: &str, to: &str) -> Result<Vec<&Link>, PlannerError> {
        let mut queue = vec![from.to_string()];
        let mut previous: BTreeMap<String, (String, usize)> = BTreeMap::new();
        let mut seen = BTreeSet::from([from.to_string()]);
        let mut head = 0;
        while head < queue.len() {
            let at = queue[head].clone();
            head += 1;
            if at == to {
                break;
            }
            let mut adjacent: Vec<_> = self
                .topology
                .links
                .iter()
                .enumerate()
                .filter(|(_, l)| l.from == at)
                .collect();
            adjacent.sort_by(|a, b| a.1.to.cmp(&b.1.to));
            for (index, link) in adjacent {
                if seen.insert(link.to.clone()) {
                    previous.insert(link.to.clone(), (at.clone(), index));
                    queue.push(link.to.clone());
                }
            }
        }
        let mut path = Vec::new();
        let mut at = to.to_string();
        while at != from {
            let Some((parent, index)) = previous.get(&at) else {
                return Err(PlannerError::Invalid(format!(
                    "no topology route from {from} to {to}"
                )));
            };
            path.push(&self.topology.links[*index]);
            at = parent.clone();
        }
        path.reverse();
        Ok(path)
    }
}

impl Tensor {
    fn elements(&self) -> Result<u64, PlannerError> {
        self.dimensions
            .iter()
            .try_fold(1u64, |n, &d| n.checked_mul(d).ok_or(PlannerError::Overflow))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scenario(memory: u64) -> Scenario {
        Scenario {
            tensor: Tensor {
                name: "weight".into(),
                dimensions: vec![8, 4],
                element_bytes: 2,
            },
            devices: vec![
                Device {
                    id: "a".into(),
                    memory_bytes: memory,
                },
                Device {
                    id: "b".into(),
                    memory_bytes: memory,
                },
            ],
            topology: Topology {
                links: vec![
                    Link {
                        from: "a".into(),
                        to: "b".into(),
                        bandwidth_bytes_per_sec: 1000.0,
                        latency_sec: 0.001,
                    },
                    Link {
                        from: "b".into(),
                        to: "a".into(),
                        bandwidth_bytes_per_sec: 1000.0,
                        latency_sec: 0.001,
                    },
                ],
            },
            layouts: vec![
                ParallelLayout {
                    kind: LayoutKind::RowParallel,
                    dimension: 0,
                },
                ParallelLayout {
                    kind: LayoutKind::ColumnParallel,
                    dimension: 1,
                },
            ],
        }
    }
    #[test]
    fn shard_dimensions_conserve_elements_and_capacity_is_explained() {
        let output = scenario(64).plan().unwrap();
        assert!(output.plans.iter().all(|p| p.feasible));
        assert!(output
            .plans
            .iter()
            .all(|p| p.shards.iter().map(|s| s.elements).sum::<u64>() == 32));
        let infeasible = scenario(31).plan().unwrap();
        assert!(infeasible
            .plans
            .iter()
            .all(|p| !p.feasible && p.reason.is_some()));
    }
}
