use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub side: Side,
    pub key: String,
    pub timestamp: u64,
    pub id: String,
    pub value: serde_json::Value,
}

impl Event {
    pub fn validate(&self) -> Result<(), JoinError> {
        if self.key.trim().is_empty() { return Err(JoinError::EmptyKey); }
        if self.id.trim().is_empty() { return Err(JoinError::EmptyId); }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side { Left, Right }

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Watermarks { pub left: u64, pub right: u64 }

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Window { pub before: u64, pub after: u64 }

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JoinOutput {
    Match { key: String, left: Event, right: Event },
    Unmatched { side: Side, event: Event },
    Evicted { side: Side, event: Event },
    Late { side: Side, event: Event, watermark: u64, allowance: u64 },
    CapacityOverflow { side: Side, event: Event, limit: usize },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JoinError { EmptyKey, EmptyId, InvalidCapacity, WatermarkRegression { side: Side, current: u64, proposed: u64 } }
impl fmt::Display for JoinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{self:?}") }
}
impl std::error::Error for JoinError {}

#[derive(Clone, Debug)]
pub struct Joiner { window: Window, lateness: u64, capacity: usize, watermarks: Watermarks, left: BTreeMap<(u64, String), Event>, right: BTreeMap<(u64, String), Event>, high_water: usize }

impl Joiner {
    pub fn new(window: Window, lateness: u64, capacity: usize) -> Result<Self, JoinError> {
        if capacity == 0 { return Err(JoinError::InvalidCapacity); }
        Ok(Self { window, lateness, capacity, watermarks: Watermarks { left: 0, right: 0 }, left: BTreeMap::new(), right: BTreeMap::new(), high_water: 0 })
    }
    pub fn watermarks(&self) -> Watermarks { self.watermarks }
    pub fn retained(&self) -> usize { self.left.len() + self.right.len() }
    pub fn high_water(&self) -> usize { self.high_water }
    pub fn push(&mut self, event: Event) -> Result<Vec<JoinOutput>, JoinError> {
        event.validate()?;
        let side_wm = self.watermark(event.side);
        if event.timestamp.saturating_add(self.lateness) < side_wm {
            return Ok(vec![JoinOutput::Late { side: event.side, event, watermark: side_wm, allowance: self.lateness }]);
        }
        let retained = self.retained();
        let mut matches = match event.side { Side::Left => self.right.values(), Side::Right => self.left.values() }
            .filter(|candidate| candidate.key == event.key && in_window(event.timestamp, candidate.timestamp, self.window)).cloned().collect::<Vec<_>>();
        matches.sort_by_key(|candidate| (candidate.timestamp, candidate.id.clone()));
        let out = matches.into_iter().map(|candidate| match event.side {
            Side::Left => JoinOutput::Match { key: event.key.clone(), left: event.clone(), right: candidate },
            Side::Right => JoinOutput::Match { key: event.key.clone(), left: candidate, right: event.clone() },
        }).collect::<Vec<_>>();
        if retained >= self.capacity { return Ok(vec![JoinOutput::CapacityOverflow { side: event.side, event, limit: self.capacity }]); }
        let key = (event.timestamp, event.id.clone());
        match event.side { Side::Left => { self.left.insert(key, event); }, Side::Right => { self.right.insert(key, event); } }
        self.high_water = self.high_water.max(self.retained());
        Ok(out)
    }
    pub fn advance(&mut self, side: Side, timestamp: u64) -> Result<Vec<JoinOutput>, JoinError> {
        let current = self.watermark(side);
        if timestamp < current { return Err(JoinError::WatermarkRegression { side, current, proposed: timestamp }); }
        match side { Side::Left => self.watermarks.left = timestamp, Side::Right => self.watermarks.right = timestamp }
        let mut out = Vec::new();
        for stored_side in [Side::Left, Side::Right] {
            let opposite_wm = match stored_side { Side::Left => self.watermarks.right, Side::Right => self.watermarks.left };
            let extension = match stored_side { Side::Left => self.window.after, Side::Right => self.window.before }.saturating_add(self.lateness);
            let cutoff = opposite_wm.saturating_sub(extension);
            let keys = match stored_side { Side::Left => &self.left, Side::Right => &self.right }.iter().filter(|((event_ts, _), _)| *event_ts < cutoff).map(|(k, _)| k.clone()).collect::<Vec<_>>();
            for key in keys { let event = match stored_side { Side::Left => self.left.remove(&key), Side::Right => self.right.remove(&key) }; if let Some(event) = event {
                let matched = self.match_exists(stored_side, &event);
                out.push(if matched { JoinOutput::Evicted { side: stored_side, event } } else { JoinOutput::Unmatched { side: stored_side, event } });
            }}
        }
        out.sort_by_key(output_order);
        Ok(out)
    }
    fn watermark(&self, side: Side) -> u64 { match side { Side::Left => self.watermarks.left, Side::Right => self.watermarks.right } }
    fn match_exists(&self, side: Side, event: &Event) -> bool {
        let other = match side { Side::Left => &self.right, Side::Right => &self.left };
        other.values().any(|candidate| candidate.key == event.key && in_window(event.timestamp, candidate.timestamp, self.window))
    }
}
fn in_window(a: u64, b: u64, window: Window) -> bool { if a <= b { b - a <= window.after } else { a - b <= window.before } }
fn output_order(output: &JoinOutput) -> (u64, Side, String) { match output { JoinOutput::Unmatched { side, event } | JoinOutput::Evicted { side, event } => (event.timestamp, *side, event.id.clone()), _ => (0, Side::Left, String::new()) } }

#[cfg(test)]
mod tests {
    use super::*;
    fn event(side: Side, id: &str, t: u64, key: &str) -> Event { Event { side, id: id.into(), timestamp: t, key: key.into(), value: serde_json::json!(id) } }
    #[test]
    fn boundary_matches_duplicates_order_and_late_arrivals() {
        let mut j = Joiner::new(Window { before: 5, after: 5 }, 2, 8).unwrap();
        j.push(event(Side::Right, "r2", 15, "k")).unwrap();
        j.push(event(Side::Right, "r1", 15, "k")).unwrap();
        let out = j.push(event(Side::Left, "l", 10, "k")).unwrap();
        assert_eq!(out.len(), 2);
        assert!(matches!(&out[0], JoinOutput::Match { right, .. } if right.id == "r1"));
        j.advance(Side::Left, 20).unwrap();
        let late = j.push(event(Side::Left, "old", 1, "k")).unwrap();
        assert!(matches!(late[0], JoinOutput::Late { .. }));
    }
    #[test]
    fn watermark_regression_and_capacity_are_explicit() {
        let mut j = Joiner::new(Window { before: 0, after: 0 }, 0, 1).unwrap();
        j.push(event(Side::Left, "a", 1, "x")).unwrap();
        assert!(matches!(j.push(event(Side::Right, "b", 1, "x")).unwrap()[0], JoinOutput::CapacityOverflow { .. }));
        j.advance(Side::Left, 2).unwrap();
        assert!(matches!(j.advance(Side::Left, 1), Err(JoinError::WatermarkRegression { .. })));
    }
    #[test]
    fn empty_key_rejected_and_watermark_boundary_retains_until_strictly_past() {
        let mut j = Joiner::new(Window { before: 1, after: 1 }, 0, 4).unwrap();
        assert_eq!(j.push(event(Side::Left, "x", 1, " ")), Err(JoinError::EmptyKey));
        j.push(event(Side::Left, "l", 1, "k")).unwrap();
        assert!(j.advance(Side::Right, 2).unwrap().is_empty());
        assert!(matches!(j.advance(Side::Right, 3).unwrap()[0], JoinOutput::Unmatched { .. }));
    }
}
