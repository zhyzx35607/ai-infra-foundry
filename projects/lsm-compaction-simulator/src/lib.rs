use serde::{Deserialize, Serialize};

pub const FORMAT_VERSION: u32 = 1;
pub mod report;
pub mod sweep;
pub mod workload;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Leveled,
    Tiered,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: u32,
    pub policy: Policy,
    pub size_ratio: f64,
    pub base_level_bytes: u64,
    pub levels: usize,
    pub compaction_bytes_per_tick: u64,
    pub max_pending_bytes: u64,
    pub tombstone_compaction_threshold: f64,
    pub initial_live_bytes: u64,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            policy: Policy::Leveled,
            size_ratio: 10.0,
            base_level_bytes: 64 * 1024 * 1024,
            levels: 6,
            compaction_bytes_per_tick: 64 * 1024 * 1024,
            max_pending_bytes: 512 * 1024 * 1024,
            tombstone_compaction_threshold: 0.25,
            initial_live_bytes: 0,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Operation {
    Ingest {
        bytes: u64,
        tombstone_bytes: u64,
        #[serde(default)]
        min_key: u64,
        #[serde(default = "max_key")]
        max_key: u64,
    },
    Query {
        key: u64,
    },
    Advance {
        ticks: u64,
    },
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WorkloadRecord {
    pub version: u32,
    pub tick: u64,
    pub operation: Operation,
}
fn max_key() -> u64 {
    u64::MAX
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Run {
    pub id: u64,
    pub level: usize,
    pub bytes: u64,
    pub tombstone_bytes: u64,
    pub min_key: u64,
    pub max_key: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Report {
    pub version: u32,
    pub tick: u64,
    pub ingested_bytes: u64,
    pub written_bytes: u64,
    pub read_bytes: u64,
    pub compaction_read_bytes: u64,
    pub live_bytes: u64,
    pub physical_bytes: u64,
    pub run_count: usize,
    pub pending_bytes: u64,
    pub stall_ticks: u64,
    pub read_fanout: f64,
    pub write_amplification: f64,
    pub read_amplification: f64,
    pub space_amplification: f64,
}
#[derive(Clone, Debug, Default)]
pub struct Metrics {
    pub ingested_bytes: u64,
    pub written_bytes: u64,
    pub read_bytes: u64,
    pub compaction_read_bytes: u64,
    pub stall_ticks: u64,
    pub query_count: u64,
    pub read_fanout_sum: u64,
}

#[derive(Clone, Debug)]
struct CompactionJob {
    target_level: usize,
    run_ids: Vec<u64>,
    remaining_bytes: u64,
    total_bytes: u64,
    tombstone_bytes: u64,
    min_key: u64,
    max_key: u64,
}

#[derive(Clone, Debug)]
pub struct Simulator {
    pub config: Config,
    pub runs: Vec<Run>,
    pub metrics: Metrics,
    pub tick: u64,
    next_id: u64,
    live_bytes: u64,
    active_compaction: Option<CompactionJob>,
    compaction_budget_tick: u64,
    compaction_bytes_used: u64,
    stall_counted_tick: Option<u64>,
}
impl Simulator {
    pub fn new(config: Config) -> Result<Self, String> {
        validate_config(&config)?;
        Ok(Self {
            live_bytes: config.initial_live_bytes,
            config,
            runs: Vec::new(),
            metrics: Metrics::default(),
            tick: 0,
            next_id: 1,
            active_compaction: None,
            compaction_budget_tick: 0,
            compaction_bytes_used: 0,
            stall_counted_tick: None,
        })
    }
    pub fn apply(&mut self, record: &WorkloadRecord) -> Result<Report, String> {
        if record.version != FORMAT_VERSION {
            return Err(format!("unsupported workload version {}", record.version));
        }
        if record.tick < self.tick {
            return Err("workload ticks must be nondecreasing".into());
        }
        if let Operation::Ingest {
            bytes,
            tombstone_bytes,
            min_key,
            max_key,
        } = &record.operation
        {
            if *bytes == 0 {
                return Err("ingest bytes must be positive".into());
            }
            if tombstone_bytes > bytes {
                return Err("tombstone bytes cannot exceed ingest bytes".into());
            }
            if min_key > max_key {
                return Err("run key range is inverted".into());
            }
        }
        let elapsed = record.tick - self.tick;
        if elapsed > 0 {
            self.advance(elapsed - 1);
            self.tick = record.tick;
        }
        match record.operation {
            Operation::Ingest {
                bytes,
                tombstone_bytes,
                min_key,
                max_key,
            } => self.ingest(bytes, tombstone_bytes, min_key, max_key)?,
            Operation::Query { key } => self.query(key),
            Operation::Advance { ticks } => self.advance(ticks),
        }
        self.schedule_compactions();
        self.record_stall_if_needed();
        Ok(self.report())
    }
    fn ingest(
        &mut self,
        bytes: u64,
        tombstones: u64,
        min_key: u64,
        max_key: u64,
    ) -> Result<(), String> {
        if bytes == 0 {
            return Err("ingest bytes must be positive".into());
        }
        if tombstones > bytes {
            return Err("tombstone bytes cannot exceed ingest bytes".into());
        }
        if min_key > max_key {
            return Err("run key range is inverted".into());
        }
        self.metrics.ingested_bytes = self.metrics.ingested_bytes.saturating_add(bytes);
        self.live_bytes = self
            .live_bytes
            .saturating_add(bytes - tombstones)
            .saturating_sub(tombstones);
        let run = Run {
            id: self.next_id,
            level: 0,
            bytes,
            tombstone_bytes: tombstones,
            min_key,
            max_key,
        };
        self.next_id = self.next_id.saturating_add(1);
        self.metrics.written_bytes = self.metrics.written_bytes.saturating_add(bytes);
        self.runs.push(run);
        Ok(())
    }
    fn advance(&mut self, ticks: u64) {
        for _ in 0..ticks {
            self.tick = self.tick.saturating_add(1);
            self.schedule_compactions();
            self.record_stall_if_needed();
        }
    }
    fn record_stall_if_needed(&mut self) {
        if self.pending_bytes() > self.config.max_pending_bytes
            && self.stall_counted_tick != Some(self.tick)
        {
            self.metrics.stall_ticks = self.metrics.stall_ticks.saturating_add(1);
            self.stall_counted_tick = Some(self.tick);
        }
    }

    fn schedule_compactions(&mut self) {
        if self.compaction_budget_tick != self.tick {
            self.compaction_budget_tick = self.tick;
            self.compaction_bytes_used = 0;
        }
        let mut budget = self
            .config
            .compaction_bytes_per_tick
            .saturating_sub(self.compaction_bytes_used);
        while budget > 0 {
            if self.active_compaction.is_none() {
                let Some((_, target_level, mut selected)) = self.compaction_candidate() else {
                    break;
                };
                selected.sort_unstable();
                let selected_runs: Vec<&Run> =
                    selected.iter().map(|index| &self.runs[*index]).collect();
                let total_bytes = saturating_sum(selected_runs.iter().map(|run| run.bytes));
                let tombstone_bytes =
                    saturating_sum(selected_runs.iter().map(|run| run.tombstone_bytes));
                let min_key = selected_runs
                    .iter()
                    .map(|run| run.min_key)
                    .min()
                    .unwrap_or(0);
                let max_key = selected_runs
                    .iter()
                    .map(|run| run.max_key)
                    .max()
                    .unwrap_or(0);
                let mut run_ids: Vec<u64> = selected_runs.iter().map(|run| run.id).collect();
                run_ids.sort_unstable();
                self.active_compaction = Some(CompactionJob {
                    target_level,
                    run_ids,
                    remaining_bytes: total_bytes,
                    total_bytes,
                    tombstone_bytes,
                    min_key,
                    max_key,
                });
            }

            let job = self
                .active_compaction
                .as_mut()
                .expect("job was just created");
            let processed = job.remaining_bytes.min(budget);
            job.remaining_bytes -= processed;
            budget -= processed;
            self.metrics.compaction_read_bytes =
                self.metrics.compaction_read_bytes.saturating_add(processed);
            self.compaction_bytes_used = self.compaction_bytes_used.saturating_add(processed);
            if job.remaining_bytes > 0 {
                break;
            }

            let job = self
                .active_compaction
                .take()
                .expect("completed compaction job");
            self.runs
                .retain(|run| job.run_ids.binary_search(&run.id).is_err());
            let surviving_bytes = job.total_bytes.saturating_sub(job.tombstone_bytes);
            let drop_tombstones = job.total_bytes > 0
                && job.tombstone_bytes as f64 / job.total_bytes as f64
                    >= self.config.tombstone_compaction_threshold;
            let output_bytes = if drop_tombstones {
                surviving_bytes
            } else {
                job.total_bytes
            };
            self.metrics.written_bytes = self.metrics.written_bytes.saturating_add(output_bytes);
            if output_bytes > 0 {
                self.runs.push(Run {
                    id: self.next_id,
                    level: job.target_level,
                    bytes: output_bytes,
                    tombstone_bytes: if drop_tombstones {
                        0
                    } else {
                        job.tombstone_bytes
                    },
                    min_key: job.min_key,
                    max_key: job.max_key,
                });
                self.next_id = self.next_id.saturating_add(1);
            }
        }
    }
    fn compaction_candidate(&self) -> Option<(usize, usize, Vec<usize>)> {
        let max_level = self.config.levels.saturating_sub(1);
        for level in 0..max_level {
            let indices: Vec<usize> = self
                .runs
                .iter()
                .enumerate()
                .filter(|(_, r)| r.level == level)
                .map(|(i, _)| i)
                .collect();
            if indices.is_empty() {
                continue;
            }
            let bytes = saturating_sum(indices.iter().map(|i| self.runs[*i].bytes));
            let triggered = match self.config.policy {
                Policy::Leveled => {
                    if level == 0 {
                        bytes > capacity(&self.config, 0)
                    } else {
                        bytes > capacity(&self.config, level)
                    }
                }
                Policy::Tiered => indices.len() >= self.config.size_ratio.ceil() as usize,
            };
            if !triggered {
                continue;
            }
            let source = indices[0];
            let mut selected = if self.config.policy == Policy::Tiered {
                indices
                    .iter()
                    .copied()
                    .take(self.config.size_ratio.ceil() as usize)
                    .collect::<Vec<_>>()
            } else {
                vec![source]
            };
            let target_indices: Vec<usize> = self
                .runs
                .iter()
                .enumerate()
                .filter(|(_, run)| {
                    run.level == level + 1
                        && selected
                            .iter()
                            .any(|source_index| overlaps(&self.runs[*source_index], run))
                })
                .map(|(index, _)| index)
                .collect();
            selected.extend(target_indices);
            return Some((source, level + 1, selected));
        }
        None
    }
    fn query(&mut self, key: u64) {
        let matching = self
            .runs
            .iter()
            .filter(|r| r.min_key <= key && key <= r.max_key);
        let mut fanout = 0_u64;
        let mut bytes = 0_u64;
        for run in matching {
            fanout += 1;
            bytes = bytes.saturating_add(run.bytes);
        }
        self.metrics.query_count = self.metrics.query_count.saturating_add(1);
        self.metrics.read_fanout_sum = self.metrics.read_fanout_sum.saturating_add(fanout);
        self.metrics.read_bytes = self.metrics.read_bytes.saturating_add(bytes);
    }
    pub fn pending_bytes(&self) -> u64 {
        if let Some(job) = &self.active_compaction {
            self.compaction_candidate()
                .map(|(_, _, selected)| {
                    saturating_sum(selected.iter().map(|index| self.runs[*index].bytes))
                })
                .unwrap_or(job.total_bytes)
                .max(job.total_bytes)
        } else {
            self.compaction_candidate()
                .map(|(_, _, selected)| {
                    saturating_sum(selected.iter().map(|index| self.runs[*index].bytes))
                })
                .unwrap_or(0)
        }
    }
    pub fn report(&self) -> Report {
        let physical = saturating_sum(self.runs.iter().map(|run| run.bytes));
        let fanout = if self.metrics.query_count == 0 {
            0.0
        } else {
            ratio(self.metrics.read_fanout_sum, self.metrics.query_count)
        };
        Report {
            version: FORMAT_VERSION,
            tick: self.tick,
            ingested_bytes: self.metrics.ingested_bytes,
            written_bytes: self.metrics.written_bytes,
            read_bytes: self.metrics.read_bytes,
            compaction_read_bytes: self.metrics.compaction_read_bytes,
            live_bytes: self.live_bytes,
            physical_bytes: physical,
            run_count: self.runs.len(),
            pending_bytes: self.pending_bytes(),
            stall_ticks: self.metrics.stall_ticks,
            read_fanout: fanout,
            write_amplification: ratio(self.metrics.written_bytes, self.metrics.ingested_bytes),
            read_amplification: fanout,
            space_amplification: ratio(physical, self.live_bytes),
        }
    }
}
fn overlaps(a: &Run, b: &Run) -> bool {
    a.min_key <= b.max_key && b.min_key <= a.max_key
}
fn capacity(config: &Config, level: usize) -> u64 {
    (config.base_level_bytes as f64 * config.size_ratio.powi(level as i32)).min(u64::MAX as f64)
        as u64
}
fn saturating_sum(values: impl Iterator<Item = u64>) -> u64 {
    values.fold(0, u64::saturating_add)
}

fn ratio(n: u64, d: u64) -> f64 {
    if d == 0 {
        0.0
    } else {
        n as f64 / d as f64
    }
}
pub fn validate_config(config: &Config) -> Result<(), String> {
    if config.version != FORMAT_VERSION {
        return Err(format!("unsupported config version {}", config.version));
    }
    if !(2.0..=100.0).contains(&config.size_ratio) {
        return Err("size_ratio must be in [2, 100]".into());
    }
    if config.base_level_bytes == 0
        || config.compaction_bytes_per_tick == 0
        || config.max_pending_bytes == 0
    {
        return Err("byte capacities and throughput must be positive".into());
    }
    if !(2..=32).contains(&config.levels) {
        return Err("levels must be in [2, 32]".into());
    }
    if !config.tombstone_compaction_threshold.is_finite()
        || !(0.0..=1.0).contains(&config.tombstone_compaction_threshold)
    {
        return Err("tombstone threshold must be in [0, 1]".into());
    }
    Ok(())
}
