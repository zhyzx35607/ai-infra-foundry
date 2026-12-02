use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Event<T> {
    pub timestamp: i64,
    pub value: T,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LatePolicy {
    Drop,
    Emit,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct JoinConfig {
    pub before: u64,
    pub after: u64,
    pub max_events_per_key: usize,
    pub late_policy: LatePolicy,
}

impl Default for JoinConfig {
    fn default() -> Self {
        Self {
            before: 0,
            after: 0,
            max_events_per_key: 1024,
            late_policy: LatePolicy::Drop,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum LateOutcome {
    Accepted,
    Dropped,
    Emitted,
    Rejected,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct JoinMatch<L, R> {
    pub key: String,
    pub left: Event<L>,
    pub right: Event<R>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PushResult<L, R> {
    pub matches: Vec<JoinMatch<L, R>>,
    pub late: LateOutcome,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Metrics {
    pub matches: u64,
    pub late_events: u64,
    pub dropped_late: u64,
    pub emitted_late: u64,
    pub rejected_late: u64,
    pub evicted_events: u64,
    pub retained_events: usize,
    pub retained_keys: usize,
    pub peak_retained_events: usize,
}

#[derive(Clone, Debug)]
struct Stored<T> {
    event: Event<T>,
    sequence: u64,
}

/// A bounded, single-process event-time interval join. Windows are inclusive.
/// Matches are ordered by opposite-side event time, then insertion sequence.
pub struct IntervalJoin<L, R, KL, KR> {
    config: JoinConfig,
    left_key: KL,
    right_key: KR,
    left: BTreeMap<String, VecDeque<Stored<L>>>,
    right: BTreeMap<String, VecDeque<Stored<R>>>,
    left_watermark: Option<i64>,
    right_watermark: Option<i64>,
    sequence: u64,
    metrics: Metrics,
}

impl<L, R, KL, KR> IntervalJoin<L, R, KL, KR>
where
    L: Clone,
    R: Clone,
    KL: Fn(&L) -> String,
    KR: Fn(&R) -> String,
{
    pub fn new(config: JoinConfig, left_key: KL, right_key: KR) -> Result<Self, String> {
        if config.max_events_per_key == 0 {
            return Err("max_events_per_key must be greater than zero".into());
        }
        Ok(Self {
            config,
            left_key,
            right_key,
            left: BTreeMap::new(),
            right: BTreeMap::new(),
            left_watermark: None,
            right_watermark: None,
            sequence: 0,
            metrics: Metrics::default(),
        })
    }

    pub fn push_left(&mut self, event: Event<L>) -> Result<PushResult<L, R>, String> {
        let key = (self.left_key)(&event.value);
        self.push_left_keyed(key, event)
    }

    pub fn push_right(&mut self, event: Event<R>) -> Result<PushResult<L, R>, String> {
        let key = (self.right_key)(&event.value);
        self.push_right_keyed(key, event)
    }

    fn next_sequence(&mut self) -> u64 {
        let value = self.sequence;
        self.sequence = self.sequence.wrapping_add(1);
        value
    }

    fn push_left_keyed(
        &mut self,
        key: String,
        event: Event<L>,
    ) -> Result<PushResult<L, R>, String> {
        if self.is_late(event.timestamp, self.right_watermark, self.config.after) {
            return self.late_result("left", key, event);
        }
        let lower = event
            .timestamp
            .saturating_sub(window_i64(self.config.before));
        let upper = event
            .timestamp
            .saturating_add(window_i64(self.config.after));
        let mut matches = self
            .right
            .get(&key)
            .into_iter()
            .flatten()
            .filter(|stored| stored.event.timestamp >= lower && stored.event.timestamp <= upper)
            .map(|stored| {
                (
                    stored.event.timestamp,
                    stored.sequence,
                    JoinMatch {
                        key: key.clone(),
                        left: event.clone(),
                        right: stored.event.clone(),
                    },
                )
            })
            .collect::<Vec<_>>();
        matches.sort_by_key(|(timestamp, sequence, _)| (*timestamp, *sequence));
        ensure_capacity(self.config.max_events_per_key, &self.left, &key)?;
        let sequence = self.next_sequence();
        self.left
            .entry(key)
            .or_default()
            .push_back(Stored { event, sequence });
        self.record_matches(matches.len());
        self.update_state_metrics();
        Ok(PushResult {
            matches: matches.into_iter().map(|(_, _, matched)| matched).collect(),
            late: LateOutcome::Accepted,
        })
    }

    fn push_right_keyed(
        &mut self,
        key: String,
        event: Event<R>,
    ) -> Result<PushResult<L, R>, String> {
        if self.is_late(event.timestamp, self.left_watermark, self.config.before) {
            return self.late_result("right", key, event);
        }
        let lower = event
            .timestamp
            .saturating_sub(window_i64(self.config.after));
        let upper = event
            .timestamp
            .saturating_add(window_i64(self.config.before));
        let mut matches = self
            .left
            .get(&key)
            .into_iter()
            .flatten()
            .filter(|stored| stored.event.timestamp >= lower && stored.event.timestamp <= upper)
            .map(|stored| {
                (
                    stored.event.timestamp,
                    stored.sequence,
                    JoinMatch {
                        key: key.clone(),
                        left: stored.event.clone(),
                        right: event.clone(),
                    },
                )
            })
            .collect::<Vec<_>>();
        matches.sort_by_key(|(timestamp, sequence, _)| (*timestamp, *sequence));
        ensure_capacity(self.config.max_events_per_key, &self.right, &key)?;
        let sequence = self.next_sequence();
        self.right
            .entry(key)
            .or_default()
            .push_back(Stored { event, sequence });
        self.record_matches(matches.len());
        self.update_state_metrics();
        Ok(PushResult {
            matches: matches.into_iter().map(|(_, _, matched)| matched).collect(),
            late: LateOutcome::Accepted,
        })
    }

    fn late_result<T>(
        &mut self,
        side: &str,
        key: String,
        event: Event<T>,
    ) -> Result<PushResult<L, R>, String> {
        self.metrics.late_events += 1;
        let outcome = match self.config.late_policy {
            LatePolicy::Drop => {
                self.metrics.dropped_late += 1;
                LateOutcome::Dropped
            }
            LatePolicy::Emit => {
                self.metrics.emitted_late += 1;
                LateOutcome::Emitted
            }
            LatePolicy::Error => {
                self.metrics.rejected_late += 1;
                return Err(format!(
                    "late {side} event at timestamp {}",
                    event.timestamp
                ));
            }
        };
        let _ = key;
        Ok(PushResult {
            matches: Vec::new(),
            late: outcome,
        })
    }

    fn is_late(&self, timestamp: i64, opposite_watermark: Option<i64>, horizon: u64) -> bool {
        opposite_watermark
            .is_some_and(|watermark| timestamp.saturating_add(window_i64(horizon)) < watermark)
    }

    fn record_matches(&mut self, count: usize) {
        self.metrics.matches += count as u64;
    }

    fn update_state_metrics(&mut self) {
        self.metrics.retained_events = self.left.values().map(VecDeque::len).sum::<usize>()
            + self.right.values().map(VecDeque::len).sum::<usize>();
        self.metrics.retained_keys = self.left.len() + self.right.len();
        self.metrics.peak_retained_events = self
            .metrics
            .peak_retained_events
            .max(self.metrics.retained_events);
    }

    pub fn advance_left_watermark(&mut self, watermark: i64) -> Result<(), String> {
        self.advance_watermark(true, watermark)
    }

    pub fn advance_right_watermark(&mut self, watermark: i64) -> Result<(), String> {
        self.advance_watermark(false, watermark)
    }

    fn advance_watermark(&mut self, left_side: bool, watermark: i64) -> Result<(), String> {
        let current = if left_side {
            &mut self.left_watermark
        } else {
            &mut self.right_watermark
        };
        if current.is_some_and(|value| watermark < value) {
            return Err("watermarks must be monotonic".into());
        }
        *current = Some(watermark);
        let left_cutoff = self
            .right_watermark
            .map(|value| value.saturating_sub(window_i64(self.config.after)));
        let right_cutoff = self
            .left_watermark
            .map(|value| value.saturating_sub(window_i64(self.config.before)));
        let evicted_left = evict(&mut self.left, left_cutoff);
        let evicted_right = evict(&mut self.right, right_cutoff);
        self.metrics.evicted_events += (evicted_left + evicted_right) as u64;
        self.update_state_metrics();
        Ok(())
    }

    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }

    pub fn retained_events(&self) -> Vec<(String, &'static str, i64, u64)> {
        let mut result = Vec::new();
        for (key, events) in &self.left {
            for stored in events {
                result.push((key.clone(), "left", stored.event.timestamp, stored.sequence));
            }
        }
        for (key, events) in &self.right {
            for stored in events {
                result.push((
                    key.clone(),
                    "right",
                    stored.event.timestamp,
                    stored.sequence,
                ));
            }
        }
        result.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then(a.1.cmp(b.1))
                .then(a.2.cmp(&b.2))
                .then(a.3.cmp(&b.3))
        });
        result
    }
}

fn window_i64(window: u64) -> i64 {
    window.min(i64::MAX as u64) as i64
}

fn ensure_capacity<T>(
    limit: usize,
    buffers: &BTreeMap<String, VecDeque<Stored<T>>>,
    key: &str,
) -> Result<(), String> {
    if buffers.get(key).map_or(0, VecDeque::len) >= limit {
        return Err(format!("per-key buffer capacity exceeded for key {key:?}"));
    }
    Ok(())
}

fn evict<T>(buffers: &mut BTreeMap<String, VecDeque<Stored<T>>>, cutoff: Option<i64>) -> usize {
    let Some(cutoff) = cutoff else {
        return 0;
    };
    let mut removed = 0;
    buffers.retain(|_, queue| {
        let old_len = queue.len();
        queue.retain(|stored| stored.event.timestamp >= cutoff);
        removed += old_len - queue.len();
        !queue.is_empty()
    });
    removed
}
