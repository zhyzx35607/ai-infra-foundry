use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, Read};

pub const MAX_EVENT_BYTES: usize = 64 * 1024;
pub const MAX_EVENTS: usize = 1_000_000;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Event {
    Alloc {
        timestamp: u64,
        id: String,
        bytes: u64,
    },
    Free {
        timestamp: u64,
        id: String,
    },
}

impl Event {
    fn timestamp(&self) -> u64 {
        match self {
            Self::Alloc { timestamp, .. } | Self::Free { timestamp, .. } => *timestamp,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub struct Config {
    #[serde(default = "one")]
    pub alignment_bytes: u64,
    #[serde(default = "one")]
    pub segment_bytes: u64,
    #[serde(default = "default_sampling")]
    pub sample_every: usize,
}

fn one() -> u64 {
    1
}
fn default_sampling() -> usize {
    1
}

impl Default for Config {
    fn default() -> Self {
        Self {
            alignment_bytes: 1,
            segment_bytes: 1,
            sample_every: 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub event_index: usize,
    pub timestamp: u64,
    pub code: String,
    pub allocation_id: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Sample {
    pub timestamp: u64,
    pub live_bytes: u64,
    pub reserved_bytes: u64,
    pub external_fragmentation_bytes: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PeakAttribution {
    pub timestamp: u64,
    pub live_bytes: u64,
    pub allocations: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Summary {
    pub schema_version: u32,
    pub event_count: usize,
    pub allocation_count: usize,
    pub diagnostic_count: usize,
    pub peak_live_bytes: u64,
    pub peak_reserved_bytes: u64,
    pub peak_attribution: PeakAttribution,
    pub diagnostics: Vec<Diagnostic>,
    pub time_series: Vec<Sample>,
}

#[derive(Debug, Clone)]
struct Allocation {
    bytes: u64,
    reserved: u64,
}

pub fn parse<R: Read>(reader: R) -> Result<Vec<Event>, String> {
    let mut events = Vec::new();
    for (line_index, line) in std::io::BufReader::new(reader).split(b'\n').enumerate() {
        let line = line.map_err(|e| format!("read error: {e}"))?;
        if line.len() > MAX_EVENT_BYTES {
            return Err(format!(
                "line {} exceeds {} bytes",
                line_index + 1,
                MAX_EVENT_BYTES
            ));
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if events.len() == MAX_EVENTS {
            return Err(format!("event limit of {MAX_EVENTS} exceeded"));
        }
        let event =
            serde_json::from_slice(&line).map_err(|e| format!("line {}: {e}", line_index + 1))?;
        events.push(event);
    }
    Ok(events)
}

fn align_up(value: u64, alignment: u64) -> Option<u64> {
    value
        .checked_add(alignment.checked_sub(1)?)
        .map(|n| n / alignment * alignment)
}

pub fn analyze(events: &[Event], config: Config) -> Result<Summary, String> {
    if config.alignment_bytes == 0 || config.segment_bytes == 0 || config.sample_every == 0 {
        return Err("alignment_bytes, segment_bytes, and sample_every must be positive".into());
    }
    if config.alignment_bytes > i64::MAX as u64 || config.segment_bytes > i64::MAX as u64 {
        return Err("alignment and segment sizes must not exceed i64::MAX".into());
    }
    let mut live: BTreeMap<String, Allocation> = BTreeMap::new();
    let mut diagnostics = Vec::new();
    let mut series = Vec::new();
    let mut last_timestamp = None;
    let mut peak_live = 0;
    let mut peak_reserved = 0;
    let mut peak_attribution = PeakAttribution {
        timestamp: 0,
        live_bytes: 0,
        allocations: Vec::new(),
    };
    let mut allocation_count = 0;
    for (index, event) in events.iter().enumerate() {
        let timestamp = event.timestamp();
        if last_timestamp.is_some_and(|last| timestamp < last) {
            let id = match event {
                Event::Alloc { id, .. } | Event::Free { id, .. } => id,
            };
            diagnostics.push(Diagnostic {
                event_index: index,
                timestamp,
                code: "out_of_order".into(),
                allocation_id: id.clone(),
                message: "timestamp is earlier than the preceding event".into(),
            });
        }
        last_timestamp = Some(timestamp);
        match event {
            Event::Alloc { id, bytes, .. } => {
                if id.is_empty() {
                    diagnostics.push(Diagnostic {
                        event_index: index,
                        timestamp,
                        code: "empty_id".into(),
                        allocation_id: id.clone(),
                        message: "allocation ID must not be empty".into(),
                    });
                } else if *bytes == 0 {
                    diagnostics.push(Diagnostic {
                        event_index: index,
                        timestamp,
                        code: "zero_size".into(),
                        allocation_id: id.clone(),
                        message: "allocation size must be positive".into(),
                    });
                } else if live.contains_key(id) {
                    diagnostics.push(Diagnostic {
                        event_index: index,
                        timestamp,
                        code: "duplicate_alloc".into(),
                        allocation_id: id.clone(),
                        message: "allocation ID is already live".into(),
                    });
                } else {
                    let requested = align_up(*bytes, config.alignment_bytes)
                        .ok_or("aligned allocation size overflow")?;
                    let reserved = align_up(requested, config.segment_bytes)
                        .ok_or("reserved allocation size overflow")?;
                    live.insert(
                        id.clone(),
                        Allocation {
                            bytes: *bytes,
                            reserved,
                        },
                    );
                    allocation_count += 1;
                }
            }
            Event::Free { id, .. } => {
                if live.remove(id).is_none() {
                    diagnostics.push(Diagnostic {
                        event_index: index,
                        timestamp,
                        code: "missing_free".into(),
                        allocation_id: id.clone(),
                        message: "free references an allocation that is not live".into(),
                    });
                }
            }
        }
        let live_bytes = live
            .values()
            .try_fold(0u64, |sum, item| sum.checked_add(item.bytes))
            .ok_or("live-byte total overflow")?;
        let reserved_bytes = live
            .values()
            .try_fold(0u64, |sum, item| sum.checked_add(item.reserved))
            .ok_or("reserved-byte total overflow")?;
        if live_bytes > peak_live {
            peak_live = live_bytes;
            peak_attribution = PeakAttribution {
                timestamp,
                live_bytes,
                allocations: live.keys().cloned().collect(),
            };
        }
        peak_reserved = peak_reserved.max(reserved_bytes);
        if index % config.sample_every == 0 || index + 1 == events.len() {
            series.push(Sample {
                timestamp,
                live_bytes,
                reserved_bytes,
                external_fragmentation_bytes: reserved_bytes
                    .checked_sub(live_bytes)
                    .ok_or("reserved bytes below live bytes")?,
            });
        }
    }
    Ok(Summary {
        schema_version: 1,
        event_count: events.len(),
        allocation_count,
        diagnostic_count: diagnostics.len(),
        peak_live_bytes: peak_live,
        peak_reserved_bytes: peak_reserved,
        peak_attribution,
        diagnostics,
        time_series: series,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_and_allocator_rounding_are_reported() {
        let events = parse(
            br#"{"op":"alloc","timestamp":1,"id":"a","bytes":17}
{"op":"free","timestamp":2,"id":"a"}
{"op":"alloc","timestamp":3,"id":"b","bytes":9}"#
                .as_slice(),
        )
        .unwrap();
        let summary = analyze(
            &events,
            Config {
                alignment_bytes: 8,
                segment_bytes: 16,
                sample_every: 1,
            },
        )
        .unwrap();
        assert_eq!(summary.peak_live_bytes, 17);
        assert_eq!(summary.peak_reserved_bytes, 32);
        assert_eq!(summary.peak_attribution.allocations, vec!["a"]);
        assert_eq!(summary.time_series[0].external_fragmentation_bytes, 15);
    }

    #[test]
    fn malformed_lifecycle_and_order_have_stable_diagnostics() {
        let events = vec![
            Event::Free {
                timestamp: 5,
                id: "missing".into(),
            },
            Event::Alloc {
                timestamp: 4,
                id: "x".into(),
                bytes: 1,
            },
            Event::Alloc {
                timestamp: 6,
                id: "x".into(),
                bytes: 2,
            },
            Event::Free {
                timestamp: 7,
                id: "x".into(),
            },
            Event::Free {
                timestamp: 8,
                id: "x".into(),
            },
        ];
        let first = analyze(&events, Config::default()).unwrap();
        let second = analyze(&events, Config::default()).unwrap();
        assert_eq!(
            first
                .diagnostics
                .iter()
                .map(|d| d.code.as_str())
                .collect::<Vec<_>>(),
            [
                "missing_free",
                "out_of_order",
                "duplicate_alloc",
                "missing_free"
            ]
        );
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
    }

    #[test]
    fn parser_enforces_line_bound_and_sampling_keeps_last_event() {
        let oversized = vec![b'a'; MAX_EVENT_BYTES + 1];
        assert!(parse(oversized.as_slice()).unwrap_err().contains("exceeds"));
        let events = vec![
            Event::Alloc {
                timestamp: 1,
                id: "a".into(),
                bytes: 1,
            },
            Event::Free {
                timestamp: 2,
                id: "a".into(),
            },
        ];
        let summary = analyze(
            &events,
            Config {
                sample_every: 10,
                ..Config::default()
            },
        )
        .unwrap();
        assert_eq!(summary.time_series.len(), 2);
        assert_eq!(summary.time_series[1].timestamp, 2);
    }
}
