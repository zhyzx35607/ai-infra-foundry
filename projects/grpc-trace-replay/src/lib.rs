use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::io::BufRead;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TraceRecord {
    pub version: u32,
    pub id: String,
    pub method: String,
    pub start_ms: u64,
    pub duration_ms: u64,
    #[serde(default)]
    pub payload_bytes: u64,
    #[serde(default)]
    pub fixture: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub deadline_ms: Option<u64>,
    #[serde(default)]
    pub retry: Retry,
    #[serde(default)]
    pub cancel_after_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Retry {
    #[serde(default)]
    pub attempt: u32,
    #[serde(default)]
    pub max_attempts: u32,
    #[serde(default)]
    pub backoff_ms: u64,
}

impl TraceRecord {
    fn validate(&self, limits: &Limits) -> Result<(), ReplayError> {
        if self.version != SCHEMA_VERSION {
            return Err(ReplayError(format!(
                "{}: unsupported schema version {}",
                self.id, self.version
            )));
        }
        if self.id.is_empty() || self.method.is_empty() {
            return Err(ReplayError("record id and method must not be empty".into()));
        }
        if self.payload_bytes > limits.max_payload_bytes {
            return Err(ReplayError(format!(
                "{}: payload exceeds configured limit",
                self.id
            )));
        }
        if self
            .fixture
            .as_ref()
            .is_some_and(|path| path.starts_with('/') || path.contains(".."))
        {
            return Err(ReplayError(format!(
                "{}: fixture must be a safe relative reference",
                self.id
            )));
        }
        if self.retry.max_attempts > 0 && self.retry.attempt >= self.retry.max_attempts {
            return Err(ReplayError(format!("{}: invalid retry attempt", self.id)));
        }
        self.start_ms
            .checked_add(self.duration_ms)
            .ok_or_else(|| ReplayError(format!("{}: time overflow", self.id)))?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Limits {
    pub max_payload_bytes: u64,
    pub max_in_flight: usize,
    pub time_scale_milli: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_payload_bytes: 1024 * 1024,
            max_in_flight: 32,
            time_scale_milli: 1000,
        }
    }
}

pub fn parse_jsonl<R: BufRead>(
    reader: R,
    limits: &Limits,
) -> Result<Vec<TraceRecord>, ReplayError> {
    let mut records = Vec::new();
    for (line, text) in reader.lines().enumerate() {
        let text = text.map_err(|e| ReplayError(format!("line {}: {e}", line + 1)))?;
        if text.trim().is_empty() || text.trim_start().starts_with('#') {
            continue;
        }
        let rec: TraceRecord = serde_json::from_str(&text)
            .map_err(|e| ReplayError(format!("line {}: {e}", line + 1)))?;
        rec.validate(limits)
            .map_err(|e| ReplayError(format!("line {}: {e}", line + 1)))?;
        records.push(rec);
    }
    records.sort_by(|a, b| a.start_ms.cmp(&b.start_ms).then(a.id.cmp(&b.id)));
    Ok(records)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CallResult {
    pub status: String,
    pub latency_ms: u64,
    pub cancelled: bool,
}

pub trait Transport {
    fn call(&mut self, record: &TraceRecord, payload: &[u8]) -> CallResult;
}

/// Implement this boundary with an HTTP/2 gRPC client to target a real service.
/// Implementations receive bounded payloads and a sanitized method/metadata record.
pub trait GrpcTransport: Transport {}

#[derive(Default)]
pub struct MockTarget;
impl Transport for MockTarget {
    fn call(&mut self, record: &TraceRecord, payload: &[u8]) -> CallResult {
        let cancelled = record
            .cancel_after_ms
            .is_some_and(|ms| ms < record.duration_ms);
        let latency_ms = record
            .cancel_after_ms
            .unwrap_or(record.duration_ms)
            .min(record.deadline_ms.unwrap_or(u64::MAX));
        let _bounded_payload_size = payload.len();
        CallResult {
            status: if cancelled {
                "CANCELLED".into()
            } else if record.deadline_ms.is_some_and(|d| record.duration_ms > d) {
                "DEADLINE_EXCEEDED".into()
            } else if record.status.is_empty() {
                "OK".into()
            } else {
                record.status.clone()
            },
            latency_ms,
            cancelled,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub calls: usize,
    pub throughput_per_second: u64,
    pub latency_p50_ms: u64,
    pub latency_p95_ms: u64,
    pub latency_p99_ms: u64,
    pub status_distribution: BTreeMap<String, usize>,
    pub deadline_misses: usize,
    pub cancellations: usize,
    pub omissions: usize,
    pub peak_in_flight: usize,
}

pub fn replay<T: Transport>(
    records: &[TraceRecord],
    limits: Limits,
    transport: &mut T,
) -> Result<Report, ReplayError> {
    if limits.max_in_flight == 0 || limits.time_scale_milli == 0 {
        return Err(ReplayError(
            "in-flight limit and time scale must be positive".into(),
        ));
    }
    let mut pending = Vec::new();
    for rec in records {
        rec.validate(&limits)?;
        pending.push(rec.clone());
    }
    pending.sort_by(|a, b| a.start_ms.cmp(&b.start_ms).then(a.id.cmp(&b.id)));
    let mut now = 0u64;
    let mut active: Vec<(u64, TraceRecord)> = Vec::new();
    let mut samples = Vec::new();
    let mut statuses = BTreeMap::new();
    let mut misses = 0;
    let mut cancellations = 0;
    let mut peak = 0;
    let omitted = 0;
    let horizon = pending
        .iter()
        .map(|r| r.start_ms.saturating_add(r.duration_ms))
        .max()
        .unwrap_or(0);
    while !pending.is_empty() || !active.is_empty() {
        active.retain(|(finish, _)| *finish > now);
        while !pending.is_empty()
            && pending[0].start_ms <= now
            && active.len() < limits.max_in_flight
        {
            let rec = pending.remove(0);
            let scaled_duration = rec.duration_ms.saturating_mul(limits.time_scale_milli) / 1000;
            let payload_len = usize::try_from(rec.payload_bytes)
                .map_err(|_| ReplayError("payload length overflows platform".into()))?;
            let result = transport.call(&rec, &vec![0; payload_len]);
            if result.cancelled {
                cancellations += 1;
            }
            if result.status == "DEADLINE_EXCEEDED" {
                misses += 1;
            }
            *statuses.entry(result.status.clone()).or_insert(0) += 1;
            samples.push(result.latency_ms);
            let duration = scaled_duration.max(1);
            let finish = now.saturating_add(duration);
            active.push((finish, rec));
            peak = peak.max(active.len());
        }
        if pending.is_empty() && active.is_empty() {
            break;
        }
        let next_active = active.iter().map(|(f, _)| *f).min().unwrap_or(u64::MAX);
        let next_pending = pending
            .first()
            .map(|r| r.start_ms.saturating_mul(limits.time_scale_milli) / 1000)
            .unwrap_or(u64::MAX);
        now = if active.len() >= limits.max_in_flight && next_pending <= now {
            next_active
        } else {
            next_pending.min(next_active)
        };
    }
    samples.sort_unstable();
    let quantile = |p: usize| {
        samples
            .get(samples.len().saturating_sub(1).saturating_mul(p) / 100)
            .copied()
            .unwrap_or(0)
    };
    let elapsed = horizon.saturating_mul(limits.time_scale_milli) / 1000;
    Ok(Report {
        calls: samples.len(),
        throughput_per_second: (samples.len() as u64)
            .saturating_mul(1000)
            .checked_div(elapsed)
            .unwrap_or(samples.len() as u64),
        latency_p50_ms: quantile(50),
        latency_p95_ms: quantile(95),
        latency_p99_ms: quantile(99),
        status_distribution: statuses,
        deadline_misses: misses,
        cancellations,
        omissions: omitted,
        peak_in_flight: peak,
    })
}

#[derive(Debug)]
pub struct ReplayError(pub String);
impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ReplayError {}

#[cfg(test)]
mod tests {
    use super::*;
    fn seeded() -> Vec<TraceRecord> {
        (0..12)
            .map(|i| TraceRecord {
                version: 1,
                id: format!("call-{i}"),
                method: "/demo.Echo/Call".into(),
                start_ms: (i % 4) as u64 * 2,
                duration_ms: 5,
                payload_bytes: 16,
                fixture: None,
                status: "OK".into(),
                deadline_ms: None,
                retry: Retry::default(),
                cancel_after_ms: if i == 2 { Some(2) } else { None },
            })
            .collect()
    }
    #[test]
    fn seeded_replay_is_repeatable_bounded_and_counts_cancellation() {
        let limits = Limits {
            max_payload_bytes: 16,
            max_in_flight: 3,
            time_scale_milli: 1000,
        };
        let a = replay(&seeded(), limits, &mut MockTarget).unwrap();
        let b = replay(&seeded(), limits, &mut MockTarget).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.cancellations, 1);
        assert!(a.peak_in_flight <= 3);
        assert_eq!(a.calls, 12);
    }
    #[test]
    fn payload_limit_is_enforced_before_transport() {
        let mut records = seeded();
        records[0].payload_bytes = 17;
        assert!(replay(
            &records,
            Limits {
                max_payload_bytes: 16,
                ..Limits::default()
            },
            &mut MockTarget
        )
        .is_err());
    }
}
