use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

const MAX_ITEMS: usize = 1_000_000;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub device_capacity_bytes: u64,
    pub allocator_alignment_bytes: u64,
    #[serde(default)]
    pub overlap: OverlapAssumption,
    pub stages: Vec<Stage>,
    pub allocations: Vec<Allocation>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OverlapAssumption {
    #[default]
    Sequential,
    Concurrent,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    pub id: String,
    #[serde(default)]
    pub stream: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Allocation {
    pub id: String,
    pub size_bytes: u64,
    pub start_stage: String,
    pub end_stage: String,
    #[serde(default)]
    pub alias_of: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LiveAllocation {
    pub id: String,
    pub requested_bytes: u64,
    pub backing_id: String,
    pub charged_bytes: u64,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct StageUsage {
    pub stage: String,
    pub live_bytes: u64,
    pub allocations: Vec<LiveAllocation>,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Report {
    pub peak_bytes: u64,
    pub peak_stages: Vec<String>,
    pub capacity_bytes: u64,
    pub headroom_bytes: i64,
    pub feasible: bool,
    pub stages: Vec<StageUsage>,
}

impl Workload {
    pub fn parse(input: &str) -> Result<Self, String> {
        let workload: Self =
            serde_json::from_str(input).map_err(|e| format!("invalid workload: {e}"))?;
        workload.validate()?;
        Ok(workload)
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.device_capacity_bytes == 0 || self.allocator_alignment_bytes == 0 {
            return Err("capacity and allocator alignment must be positive".into());
        }
        if self.stages.is_empty()
            || self.stages.len() > MAX_ITEMS
            || self.allocations.len() > MAX_ITEMS
        {
            return Err("stages and allocations must be within supported limits".into());
        }
        let mut stage_index = HashMap::new();
        for (i, stage) in self.stages.iter().enumerate() {
            if stage.id.is_empty() || stage_index.insert(stage.id.as_str(), i).is_some() {
                return Err(format!("stage id is empty or duplicated: {}", stage.id));
            }
        }
        let mut ids = HashMap::new();
        for (i, a) in self.allocations.iter().enumerate() {
            if a.id.is_empty() || a.size_bytes == 0 || ids.insert(a.id.as_str(), i).is_some() {
                return Err(format!(
                    "allocation id is empty or duplicated, or size is zero: {}",
                    a.id
                ));
            }
            let s = *stage_index
                .get(a.start_stage.as_str())
                .ok_or_else(|| format!("allocation {} references unknown start stage", a.id))?;
            let e = *stage_index
                .get(a.end_stage.as_str())
                .ok_or_else(|| format!("allocation {} references unknown end stage", a.id))?;
            if s > e {
                return Err(format!("allocation {} ends before it starts", a.id));
            }
        }
        for a in &self.allocations {
            if let Some(parent) = &a.alias_of {
                if parent == &a.id {
                    return Err(format!("allocation {} aliases itself", a.id));
                }
                let p = *ids.get(parent.as_str()).ok_or_else(|| {
                    format!("allocation {} aliases unknown allocation {parent}", a.id)
                })?;
                let backing = &self.allocations[p];
                if backing.alias_of.is_some() {
                    return Err(format!(
                        "alias {} must refer directly to a backing allocation",
                        a.id
                    ));
                }
                if a.size_bytes > backing.size_bytes
                    || a.start_stage != backing.start_stage
                    || a.end_stage != backing.end_stage
                {
                    return Err(format!(
                        "alias {} must fit its backing allocation and have identical lifetime",
                        a.id
                    ));
                }
            }
        }
        Ok(())
    }
    pub fn analyze(&self) -> Result<Report, String> {
        self.validate()?;
        let indices: HashMap<&str, usize> = self
            .stages
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.as_str(), i))
            .collect();
        let mut groups: HashMap<&str, Vec<&Allocation>> = HashMap::new();
        for a in &self.allocations {
            groups
                .entry(a.alias_of.as_deref().unwrap_or(&a.id))
                .or_default()
                .push(a);
        }
        let mut charged = HashMap::<&str, u64>::new();
        for (backing, members) in &groups {
            let max_size = members.iter().map(|a| a.size_bytes).max().unwrap_or(0);
            let align = self.allocator_alignment_bytes;
            let rounded = max_size
                .checked_add(align - 1)
                .ok_or("rounded allocation size overflows u64")?
                / align
                * align;
            charged.insert(*backing, rounded);
        }
        let mut usage = Vec::new();
        let mut peak = 0u64;
        let mut peak_stages = Vec::new();
        for (i, stage) in self.stages.iter().enumerate() {
            let mut live_backings = BTreeSet::new();
            for (backing, members) in &groups {
                let allocation = members[0];
                let start = indices[allocation.start_stage.as_str()];
                let end = indices[allocation.end_stage.as_str()];
                let allocation_stream = &self.stages[start].stream;
                let interval_live = (start..=end).contains(&i);
                let overlaps = self.overlap == OverlapAssumption::Concurrent
                    && allocation_stream != &stage.stream;
                if interval_live || overlaps {
                    live_backings.insert(*backing);
                }
            }
            let mut live = Vec::new();
            let mut total = 0u64;
            for backing in live_backings {
                let members = &groups[backing];
                let charge = charged[backing];
                total = total
                    .checked_add(charge)
                    .ok_or("total memory overflows u64")?;
                for a in members {
                    live.push(LiveAllocation {
                        id: a.id.clone(),
                        requested_bytes: a.size_bytes,
                        backing_id: backing.to_string(),
                        charged_bytes: if a.alias_of.is_some() { 0 } else { charge },
                    });
                }
            }
            live.sort_by(|a, b| a.id.cmp(&b.id));
            if total > peak {
                peak = total;
                peak_stages.clear();
                peak_stages.push(stage.id.clone());
            } else if total == peak {
                peak_stages.push(stage.id.clone());
            }
            usage.push(StageUsage {
                stage: stage.id.clone(),
                live_bytes: total,
                allocations: live,
            });
        }
        let feasible = peak <= self.device_capacity_bytes;
        let headroom = if feasible {
            (self.device_capacity_bytes - peak).min(i64::MAX as u64) as i64
        } else {
            -((peak - self.device_capacity_bytes).min(i64::MAX as u64) as i64)
        };
        Ok(Report {
            peak_bytes: peak,
            peak_stages,
            capacity_bytes: self.device_capacity_bytes,
            headroom_bytes: headroom,
            feasible,
            stages: usage,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(overlap: &str) -> Workload {
        Workload::parse(&format!(r#"{{"device_capacity_bytes":32,"allocator_alignment_bytes":8,"overlap":"{overlap}","stages":[{{"id":"a","stream":"s0"}},{{"id":"b","stream":"s1"}}],"allocations":[{{"id":"x","size_bytes":9,"start_stage":"a","end_stage":"b"}},{{"id":"view","size_bytes":4,"start_stage":"a","end_stage":"b","alias_of":"x"}},{{"id":"y","size_bytes":8,"start_stage":"b","end_stage":"b"}}]}}"#)).unwrap()
    }
    #[test]
    fn alias_and_alignment_are_charged_once() {
        let r = fixture("sequential").analyze().unwrap();
        assert_eq!(r.peak_bytes, 24);
        assert_eq!(
            r.stages[1]
                .allocations
                .iter()
                .find(|a| a.id == "view")
                .unwrap()
                .charged_bytes,
            0
        );
    }
    #[test]
    fn concurrent_streams_overlap_and_capacity_boundary_is_feasible() {
        let mut w = fixture("concurrent");
        w.device_capacity_bytes = 24;
        let r = w.analyze().unwrap();
        assert_eq!(r.peak_bytes, 24);
        assert!(r.feasible);
        assert_eq!(r.headroom_bytes, 0);
    }
    #[test]
    fn overcommit_is_attributed() {
        let mut w = fixture("sequential");
        w.device_capacity_bytes = 23;
        let r = w.analyze().unwrap();
        assert!(!r.feasible);
        assert_eq!(r.headroom_bytes, -1);
        assert_eq!(r.peak_stages, vec!["b"]);
    }
    #[test]
    fn invalid_alias_lifetime_is_rejected() {
        let mut w = fixture("sequential");
        w.allocations[1].end_stage = "a".into();
        assert!(w.validate().is_err());
    }
}
