use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pipeline {
    pub duration: u64,
    pub message_bytes: u64,
    pub arrival: ArrivalProfile,
    pub stages: Vec<Stage>,
    #[serde(default)]
    pub policy: OverflowPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ArrivalProfile {
    Steady {
        per_tick: u64,
    },
    Bursts {
        baseline_per_tick: u64,
        bursts: Vec<Burst>,
    },
    Seeded {
        baseline_per_tick: u64,
        burst_probability_ppm: u32,
        burst_min: u64,
        burst_max: u64,
        seed: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Burst {
    pub start: u64,
    pub duration: u64,
    pub per_tick: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stage {
    pub name: String,
    pub service_per_tick: u64,
    pub capacity: usize,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverflowPolicy {
    #[default]
    Block,
    DropNewest,
}

#[derive(Debug, Serialize, Clone)]
pub struct StageSummary {
    pub name: String,
    pub capacity: usize,
    pub peak_occupancy: usize,
    pub final_occupancy: usize,
    pub accepted: u64,
    pub completed: u64,
    pub dropped: u64,
    pub blocked_ticks: u64,
    pub throughput_per_tick: f64,
    pub memory_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct SimulationSummary {
    pub duration: u64,
    pub offered: u64,
    pub delivered: u64,
    pub dropped: u64,
    pub backpressured: u64,
    pub buffered: u64,
    pub conservation_holds: bool,
    pub bottleneck_stage: Option<String>,
    pub stages: Vec<StageSummary>,
}

#[derive(Debug, Serialize)]
pub struct SizingSummary {
    pub feasible: bool,
    pub memory_bytes: u64,
    pub capacities: Vec<usize>,
    pub unmet_guarantees: Vec<String>,
}

#[derive(Debug)]
pub enum PlannerError {
    Invalid(String),
    Overflow,
}
impl std::fmt::Display for PlannerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(s) => f.write_str(s),
            Self::Overflow => f.write_str("numeric overflow"),
        }
    }
}
impl std::error::Error for PlannerError {}

impl Pipeline {
    pub fn validate(&self) -> Result<(), PlannerError> {
        if self.duration == 0
            || usize::try_from(self.duration).is_err()
            || self.message_bytes == 0
            || self.stages.is_empty()
        {
            return Err(PlannerError::Invalid(
                "duration must fit memory and be nonzero; message_bytes and stages must be nonzero"
                    .into(),
            ));
        }
        if self
            .stages
            .iter()
            .any(|s| s.name.is_empty() || s.service_per_tick == 0 || s.capacity == 0)
        {
            return Err(PlannerError::Invalid(
                "stage names, service rates, and capacities must be nonzero".into(),
            ));
        }
        if let ArrivalProfile::Seeded {
            burst_probability_ppm,
            burst_min,
            burst_max,
            ..
        } = self.arrival
        {
            if burst_probability_ppm > 1_000_000 || burst_min > burst_max || burst_max == u64::MAX {
                return Err(PlannerError::Invalid(
                    "invalid seeded arrival parameters".into(),
                ));
            }
        }
        Ok(())
    }

    fn arrivals(&self) -> Result<Vec<u64>, PlannerError> {
        let mut out = vec![0; self.duration as usize];
        match &self.arrival {
            ArrivalProfile::Steady { per_tick } => out.fill(*per_tick),
            ArrivalProfile::Bursts {
                baseline_per_tick,
                bursts,
            } => {
                out.fill(*baseline_per_tick);
                for b in bursts {
                    let end = b.start.saturating_add(b.duration).min(self.duration);
                    for t in b.start.min(self.duration)..end {
                        out[t as usize] = out[t as usize]
                            .checked_add(b.per_tick)
                            .ok_or(PlannerError::Overflow)?;
                    }
                }
            }
            ArrivalProfile::Seeded {
                baseline_per_tick,
                burst_probability_ppm,
                burst_min,
                burst_max,
                seed,
            } => {
                out.fill(*baseline_per_tick);
                let mut rng = *seed;
                for slot in &mut out {
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    if rng % 1_000_000 < u64::from(*burst_probability_ppm) {
                        let span = burst_max - burst_min + 1;
                        *slot = slot
                            .checked_add(burst_min + rng.rotate_left(29) % span)
                            .ok_or(PlannerError::Overflow)?;
                    }
                }
            }
        }
        Ok(out)
    }

    pub fn simulate(&self) -> Result<SimulationSummary, PlannerError> {
        self.validate()?;
        let arrivals = self.arrivals()?;
        let n = self.stages.len();
        let mut queues: Vec<VecDeque<()>> = (0..n).map(|_| VecDeque::new()).collect();
        let (mut accepted, mut completed, mut dropped, mut blocked, mut peaks) = (
            vec![0u64; n],
            vec![0u64; n],
            vec![0u64; n],
            vec![0u64; n],
            vec![0usize; n],
        );
        let mut offered = 0u64;
        for &incoming in &arrivals {
            // Downstream-first processing gives each message at most one stage of progress per tick.
            for i in (0..n).rev() {
                let limit = self.stages[i].service_per_tick as usize;
                for _ in 0..limit {
                    let Some(()) = queues[i].front() else { break };
                    if i + 1 < n && queues[i + 1].len() >= self.stages[i + 1].capacity {
                        blocked[i] += 1;
                        break;
                    }
                    queues[i].pop_front();
                    completed[i] += 1;
                    if i + 1 < n {
                        queues[i + 1].push_back(());
                        accepted[i + 1] += 1;
                        peaks[i + 1] = peaks[i + 1].max(queues[i + 1].len());
                    }
                }
            }
            offered = offered
                .checked_add(incoming)
                .ok_or(PlannerError::Overflow)?;
            for _ in 0..incoming {
                if queues[0].len() < self.stages[0].capacity {
                    queues[0].push_back(());
                    accepted[0] += 1;
                    peaks[0] = peaks[0].max(queues[0].len());
                } else {
                    match self.policy {
                        OverflowPolicy::DropNewest => dropped[0] += 1,
                        OverflowPolicy::Block => { /* Source is backpressured; not admitted. */ }
                    }
                }
            }
        }
        let delivered = completed[n - 1];
        let buffered: u64 = queues.iter().map(|q| q.len() as u64).sum();
        let total_dropped: u64 = dropped.iter().sum();
        let backpressured = offered
            .saturating_sub(accepted[0])
            .saturating_sub(dropped[0]);
        let stages = self
            .stages
            .iter()
            .enumerate()
            .map(|(i, s)| StageSummary {
                name: s.name.clone(),
                capacity: s.capacity,
                peak_occupancy: peaks[i],
                final_occupancy: queues[i].len(),
                accepted: accepted[i],
                completed: completed[i],
                dropped: dropped[i],
                blocked_ticks: blocked[i],
                throughput_per_tick: completed[i] as f64 / self.duration as f64,
                memory_bytes: (s.capacity as u64).saturating_mul(self.message_bytes),
            })
            .collect::<Vec<_>>();
        let bottleneck_stage = stages
            .iter()
            .min_by(|a, b| a.throughput_per_tick.total_cmp(&b.throughput_per_tick))
            .map(|s| s.name.clone());
        let conservation_holds = offered
            == delivered
                .saturating_add(buffered)
                .saturating_add(total_dropped)
                .saturating_add(backpressured);
        Ok(SimulationSummary {
            duration: self.duration,
            offered,
            delivered,
            dropped: total_dropped,
            backpressured,
            buffered,
            conservation_holds,
            bottleneck_stage,
            stages,
        })
    }

    pub fn size_buffers(
        &self,
        burst_window: u64,
        max_capacity: usize,
        guarantee_no_loss: bool,
    ) -> Result<SizingSummary, PlannerError> {
        self.validate()?;
        let arrivals = self.arrivals()?;
        let mut capacities = Vec::with_capacity(self.stages.len());
        let mut unmet = Vec::new();
        for (i, stage) in self.stages.iter().enumerate() {
            let service = stage.service_per_tick;
            let required = if i == 0 {
                let mut backlog = 0u64;
                let mut peak = 0u64;
                for (t, a) in arrivals.iter().enumerate() {
                    backlog = backlog.saturating_add(*a);
                    if t as u64 >= burst_window {
                        backlog = backlog.saturating_sub(service);
                    }
                    peak = peak.max(backlog);
                }
                peak
            } else {
                burst_window
                    .saturating_mul(self.stages[i - 1].service_per_tick.saturating_sub(service))
            };
            let cap = required.min(max_capacity as u64) as usize;
            capacities.push(cap.max(1));
            if required > max_capacity as u64 {
                unmet.push(format!(
                    "stage {} requires {required} slots, configured search limit is {max_capacity}",
                    stage.name
                ));
            }
            if guarantee_no_loss
                && service < self.stages[i.saturating_sub(1)].service_per_tick
                && i > 0
                && burst_window == 0
            {
                unmet.push(format!(
                    "stage {} cannot absorb upstream burst with a zero burst window",
                    stage.name
                ));
            }
        }
        let memory_bytes = capacities
            .iter()
            .try_fold(0u64, |sum, c| {
                sum.checked_add((*c as u64).checked_mul(self.message_bytes)?)
            })
            .ok_or(PlannerError::Overflow)?;
        Ok(SizingSummary {
            feasible: unmet.is_empty(),
            memory_bytes,
            capacities,
            unmet_guarantees: unmet,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(arrival: ArrivalProfile, policy: OverflowPolicy) -> Pipeline {
        Pipeline {
            duration: 8,
            message_bytes: 128,
            arrival,
            policy,
            stages: vec![
                Stage {
                    name: "ingest".into(),
                    service_per_tick: 3,
                    capacity: 16,
                },
                Stage {
                    name: "sink".into(),
                    service_per_tick: 2,
                    capacity: 16,
                },
            ],
        }
    }
    #[test]
    fn steady_pipeline_conserves_and_is_deterministic() {
        let p = sample(
            ArrivalProfile::Steady { per_tick: 1 },
            OverflowPolicy::Block,
        );
        let a = p.simulate().unwrap();
        let b = p.simulate().unwrap();
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert!(a.conservation_holds);
        assert_eq!(a.offered, 8);
    }
    #[test]
    fn overloaded_drop_policy_respects_capacity_and_accounts_loss() {
        let p = sample(
            ArrivalProfile::Bursts {
                baseline_per_tick: 0,
                bursts: vec![Burst {
                    start: 0,
                    duration: 4,
                    per_tick: 10,
                }],
            },
            OverflowPolicy::DropNewest,
        );
        let s = p.simulate().unwrap();
        assert!(s.conservation_holds);
        assert!(s.stages.iter().all(|x| x.peak_occupancy <= x.capacity));
        assert!(s.dropped > 0);
    }

    #[test]
    fn blocked_source_is_reported_separately_from_loss() {
        let p = Pipeline {
            duration: 2,
            message_bytes: 64,
            arrival: ArrivalProfile::Steady { per_tick: 4 },
            stages: vec![Stage {
                name: "only".into(),
                service_per_tick: 1,
                capacity: 1,
            }],
            policy: OverflowPolicy::Block,
        };
        let s = p.simulate().unwrap();
        assert_eq!(s.dropped, 0);
        assert!(s.backpressured > 0);
        assert_eq!(
            s.offered,
            s.delivered + s.buffered + s.dropped + s.backpressured
        );
    }

    #[test]
    fn sizing_explains_search_limit() {
        let p = sample(
            ArrivalProfile::Steady { per_tick: 20 },
            OverflowPolicy::Block,
        );
        let s = p.size_buffers(5, 2, true).unwrap();
        assert!(!s.feasible);
        assert!(!s.unmet_guarantees.is_empty());
    }
}
