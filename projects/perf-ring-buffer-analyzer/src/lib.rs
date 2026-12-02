use serde::{Deserialize, Serialize};
use std::io::Read;

const NS_PER_SECOND: u128 = 1_000_000_000;

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_input_bytes: usize,
    pub max_nesting: usize,
    pub max_rate_segments: usize,
    pub max_loss_records: usize,
    pub max_duration_ns: u64,
    pub max_model_steps: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_input_bytes: 4 * 1024 * 1024,
            max_nesting: 32,
            max_rate_segments: 100_000,
            max_loss_records: 100_000,
            max_duration_ns: 86_400_000_000_000,
            max_model_steps: 1_000_000,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    pub time_unit: String,
    pub duration_ns: u64,
    pub ring_capacity_samples: u64,
    pub producer_rates: Vec<RateSegment>,
    pub drain_interval_ns: u64,
    pub drain_rate_samples_per_second: u64,
    #[serde(default)]
    pub loss_records: Vec<LossRecord>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RateSegment {
    pub start_ns: u64,
    pub end_ns: u64,
    pub samples_per_second: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LossRecord {
    pub time_ns: u64,
    pub samples: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Analysis {
    pub version: u32,
    pub duration_ns: u64,
    pub capacity_samples: u64,
    pub drain_interval_ns: u64,
    pub drain_rate_samples_per_second: u64,
    pub producer_peak_rate_samples_per_second: u64,
    pub produced_samples: u64,
    pub drained_samples: u64,
    pub predicted_lost_samples: u64,
    pub observed_lost_samples: u64,
    pub peak_occupancy_samples: u64,
    pub final_occupancy_samples: u64,
    pub occupancy_within_capacity: bool,
    pub segment_losses: Vec<SegmentLoss>,
    pub sensitivity: Vec<Sensitivity>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SegmentLoss {
    pub segment_index: usize,
    pub start_ns: u64,
    pub end_ns: u64,
    pub producer_rate_samples_per_second: u64,
    pub predicted_lost_samples: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Sensitivity {
    pub change: String,
    pub predicted_lost_samples: u64,
    pub loss_reduction_samples: u64,
}

pub fn parse<R: Read>(reader: R, limits: &Limits) -> Result<Manifest, String> {
    let mut bytes = Vec::new();
    reader
        .take(limits.max_input_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > limits.max_input_bytes {
        return Err(format!("input exceeds {} bytes", limits.max_input_bytes));
    }
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("malformed JSON: {e}"))?;
    if nesting(&value, 0) > limits.max_nesting {
        return Err(format!("JSON nesting exceeds {}", limits.max_nesting));
    }
    let manifest: Manifest =
        serde_json::from_value(value).map_err(|e| format!("invalid manifest: {e}"))?;
    validate(&manifest, limits)?;
    Ok(manifest)
}

fn nesting(value: &serde_json::Value, depth: usize) -> usize {
    match value {
        serde_json::Value::Array(items) => items
            .iter()
            .map(|v| nesting(v, depth + 1))
            .max()
            .unwrap_or(depth),
        serde_json::Value::Object(items) => items
            .values()
            .map(|v| nesting(v, depth + 1))
            .max()
            .unwrap_or(depth),
        _ => depth,
    }
}

pub fn validate(m: &Manifest, limits: &Limits) -> Result<(), String> {
    if m.version != 1 {
        return Err("version must be 1".into());
    }
    if m.time_unit != "ns" {
        return Err("time_unit must be ns".into());
    }
    if m.duration_ns == 0 || m.duration_ns > limits.max_duration_ns {
        return Err("duration_ns is outside supported bounds".into());
    }
    if m.ring_capacity_samples == 0 || m.drain_interval_ns == 0 {
        return Err("ring capacity and drain interval must be positive".into());
    }
    if m.producer_rates.is_empty() || m.producer_rates.len() > limits.max_rate_segments {
        return Err("producer_rates count is outside supported bounds".into());
    }
    if m.loss_records.len() > limits.max_loss_records {
        return Err("loss_records count exceeds limit".into());
    }
    let half_interval = (m.drain_interval_ns / 2).max(1);
    let largest_step_count = m.duration_ns.div_ceil(half_interval);
    if largest_step_count > limits.max_model_steps {
        return Err("drain cadence exceeds model step limit".into());
    }
    let mut end = 0;
    let mut total_production = 0u128;
    for s in &m.producer_rates {
        if s.start_ns != end || s.end_ns <= s.start_ns || s.end_ns > m.duration_ns {
            return Err(
                "producer rate segments must be ordered, contiguous, and within duration".into(),
            );
        }
        let segment_numerator =
            u128::from(s.samples_per_second) * u128::from(s.end_ns - s.start_ns);
        total_production += segment_numerator.div_ceil(NS_PER_SECOND);
        if total_production > u128::from(u64::MAX) {
            return Err("predicted production exceeds supported sample count".into());
        }
        end = s.end_ns;
    }
    if end != m.duration_ns {
        return Err("producer rate segments must cover the full duration".into());
    }
    if m.loss_records.iter().any(|l| l.time_ns > m.duration_ns) {
        return Err("loss record time exceeds duration".into());
    }
    Ok(())
}

#[derive(Clone)]
struct ModelResult {
    produced: u64,
    drained: u64,
    lost: u64,
    peak: u64,
    final_q: u64,
    segment_losses: Vec<u64>,
}

fn simulate(m: &Manifest, capacity: u64, interval: u64) -> ModelResult {
    let mut now = 0u64;
    let mut next_drain = interval;
    let mut seg_idx = 0usize;
    let mut q = 0u64;
    let mut peak = 0u64;
    let (mut produced, mut drained, mut lost, mut arrival_rem, mut drain_rem) =
        (0u64, 0u64, 0u64, 0u128, 0u128);
    let mut segment_losses = vec![0u64; m.producer_rates.len()];
    while now < m.duration_ns {
        while seg_idx + 1 < m.producer_rates.len() && now >= m.producer_rates[seg_idx].end_ns {
            seg_idx += 1;
        }
        let seg = &m.producer_rates[seg_idx];
        let stop = m.duration_ns.min(seg.end_ns).min(next_drain);
        let delta = stop - now;
        let numerator = u128::from(seg.samples_per_second) * u128::from(delta) + arrival_rem;
        let arrivals = (numerator / NS_PER_SECOND) as u64;
        arrival_rem = numerator % NS_PER_SECOND;
        produced += arrivals;
        let admitted = arrivals.min(capacity.saturating_sub(q));
        q += admitted;
        lost += arrivals - admitted;
        segment_losses[seg_idx] += arrivals - admitted;
        peak = peak.max(q);
        now = stop;
        if now == next_drain {
            let service_numerator =
                u128::from(m.drain_rate_samples_per_second) * u128::from(interval) + drain_rem;
            let service = (service_numerator / NS_PER_SECOND).min(u128::from(q)) as u64;
            drain_rem = service_numerator % NS_PER_SECOND;
            let actual = q.min(service);
            q -= actual;
            drained += actual;
            next_drain = next_drain.saturating_add(interval);
            if next_drain == u64::MAX && now < m.duration_ns {
                next_drain = m.duration_ns;
            }
        }
    }
    ModelResult {
        produced,
        drained,
        lost,
        peak,
        final_q: q,
        segment_losses,
    }
}

pub fn analyze(m: &Manifest, limits: &Limits) -> Result<Analysis, String> {
    validate(m, limits)?;
    let baseline = simulate(m, m.ring_capacity_samples, m.drain_interval_ns);
    let observed_lost_samples = m
        .loss_records
        .iter()
        .try_fold(0u64, |n, r| n.checked_add(r.samples))
        .ok_or("observed loss count overflow")?;
    let mut alternatives = Vec::new();
    for (label, capacity, interval) in [
        (
            "capacity_2x",
            m.ring_capacity_samples.saturating_mul(2),
            m.drain_interval_ns,
        ),
        (
            "drain_interval_half",
            m.ring_capacity_samples,
            (m.drain_interval_ns / 2).max(1),
        ),
    ] {
        let result = simulate(m, capacity, interval);
        alternatives.push(Sensitivity {
            change: label.into(),
            predicted_lost_samples: result.lost,
            loss_reduction_samples: baseline.lost.saturating_sub(result.lost),
        });
    }
    alternatives.sort_by(|a, b| {
        b.loss_reduction_samples
            .cmp(&a.loss_reduction_samples)
            .then_with(|| a.change.cmp(&b.change))
    });
    let segment_losses = baseline
        .segment_losses
        .iter()
        .zip(&m.producer_rates)
        .enumerate()
        .map(
            |(segment_index, (predicted_lost_samples, segment))| SegmentLoss {
                segment_index,
                start_ns: segment.start_ns,
                end_ns: segment.end_ns,
                producer_rate_samples_per_second: segment.samples_per_second,
                predicted_lost_samples: *predicted_lost_samples,
            },
        )
        .collect();
    Ok(Analysis {
        version: 1,
        duration_ns: m.duration_ns,
        capacity_samples: m.ring_capacity_samples,
        drain_interval_ns: m.drain_interval_ns,
        drain_rate_samples_per_second: m.drain_rate_samples_per_second,
        producer_peak_rate_samples_per_second: m
            .producer_rates
            .iter()
            .map(|s| s.samples_per_second)
            .max()
            .unwrap_or(0),
        produced_samples: baseline.produced,
        drained_samples: baseline.drained,
        predicted_lost_samples: baseline.lost,
        observed_lost_samples,
        peak_occupancy_samples: baseline.peak,
        final_occupancy_samples: baseline.final_q,
        occupancy_within_capacity: baseline.peak <= m.ring_capacity_samples,
        segment_losses,
        sensitivity: alternatives,
    })
}
