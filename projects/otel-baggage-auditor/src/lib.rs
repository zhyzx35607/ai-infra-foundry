use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io::BufRead};

pub mod policy;
pub use policy::{audit_items, Policy, PolicyFinding, ValueConstraint};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BaggageItem {
    pub key: String,
    pub value: String,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Event {
    pub event_id: String,
    pub service: String,
    #[serde(default)]
    pub parent_event_id: Option<String>,
    #[serde(default)]
    pub baggage: Vec<BaggageItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub code: String,
    pub edge: String,
    pub key: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct EdgeStats {
    pub parent: String,
    pub child: String,
    pub missing: usize,
    pub changed: usize,
    pub introduced: usize,
    pub policy_violations: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub events: usize,
    pub edges: usize,
    pub findings: Vec<Finding>,
    pub edge_stats: Vec<EdgeStats>,
    pub baggage_items: usize,
    pub baggage_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}
impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}
impl std::error::Error for ParseError {}

pub fn parse_events<R: BufRead>(
    reader: R,
    max_line_bytes: usize,
    max_events: usize,
) -> Result<Vec<Event>, ParseError> {
    let mut events = Vec::new();
    for (idx, line) in reader.split(b'\n').enumerate() {
        let line_no = idx + 1;
        let bytes = line.map_err(|e| ParseError {
            line: line_no,
            message: e.to_string(),
        })?;
        if bytes.len() > max_line_bytes {
            return Err(ParseError {
                line: line_no,
                message: format!("record exceeds {max_line_bytes} byte limit"),
            });
        }
        if bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if events.len() >= max_events {
            return Err(ParseError {
                line: line_no,
                message: format!("event count exceeds {max_events} limit"),
            });
        }
        let event: Event = serde_json::from_slice(&bytes).map_err(|e| ParseError {
            line: line_no,
            message: e.to_string(),
        })?;
        if event.event_id.is_empty() || event.service.is_empty() {
            return Err(ParseError {
                line: line_no,
                message: "event_id and service must be non-empty".into(),
            });
        }
        if event.baggage.iter().any(|item| item.key.is_empty()) {
            return Err(ParseError {
                line: line_no,
                message: "baggage keys must be non-empty".into(),
            });
        }
        let mut keys = std::collections::BTreeSet::new();
        if event
            .baggage
            .iter()
            .any(|item| !keys.insert(item.key.as_str()))
        {
            return Err(ParseError {
                line: line_no,
                message: "duplicate baggage key".into(),
            });
        }
        if events
            .iter()
            .any(|existing: &Event| existing.event_id == event.event_id)
        {
            return Err(ParseError {
                line: line_no,
                message: format!("duplicate event_id {:?}", event.event_id),
            });
        }
        events.push(event);
    }
    Ok(events)
}

fn item_map(items: &[BaggageItem]) -> BTreeMap<String, String> {
    items
        .iter()
        .map(|i| (i.key.clone(), i.value.clone()))
        .collect()
}

pub fn analyze(events: &[Event], policy: &Policy) -> Report {
    let by_id: BTreeMap<&str, &Event> = events.iter().map(|e| (e.event_id.as_str(), e)).collect();
    let mut findings = Vec::new();
    let mut edge_stats = Vec::new();
    for child in events.iter().filter(|e| e.parent_event_id.is_some()) {
        let parent_id = child.parent_event_id.as_deref().unwrap_or_default();
        let edge = format!(
            "{} -> {}",
            by_id
                .get(parent_id)
                .map_or("<missing-parent>", |p| p.service.as_str()),
            child.service
        );
        let Some(parent) = by_id.get(parent_id) else {
            findings.push(Finding {
                code: "missing_parent".into(),
                edge: edge.clone(),
                key: None,
                message: format!("parent event {parent_id:?} was not found"),
            });
            continue;
        };
        let before = item_map(&parent.baggage);
        let after = item_map(&child.baggage);
        let (mut missing, mut changed, mut introduced) = (0, 0, 0);
        for (key, value) in &before {
            match after.get(key) {
                None => {
                    missing += 1;
                    findings.push(Finding {
                        code: "dropped".into(),
                        edge: edge.clone(),
                        key: Some(key.clone()),
                        message: "baggage item was dropped at service boundary".into(),
                    });
                }
                Some(next) if next != value => {
                    changed += 1;
                    findings.push(Finding {
                        code: "mutated".into(),
                        edge: edge.clone(),
                        key: Some(key.clone()),
                        message: "baggage value changed at service boundary".into(),
                    });
                }
                _ => {}
            }
        }
        for key in after.keys().filter(|k| !before.contains_key(*k)) {
            introduced += 1;
            findings.push(Finding {
                code: "introduced".into(),
                edge: edge.clone(),
                key: Some(key.clone()),
                message: "baggage item was introduced at service boundary".into(),
            });
        }
        let policy_findings = audit_items(&after, policy);
        for violation in &policy_findings {
            findings.push(Finding {
                code: violation.code.clone(),
                edge: edge.clone(),
                key: violation.key.clone(),
                message: violation.message.clone(),
            });
        }
        edge_stats.push(EdgeStats {
            parent: parent.service.clone(),
            child: child.service.clone(),
            missing,
            changed,
            introduced,
            policy_violations: policy_findings.len(),
        });
    }
    let baggage_items = events.iter().map(|e| e.baggage.len()).sum();
    let baggage_bytes = events
        .iter()
        .flat_map(|e| &e.baggage)
        .map(|i| i.key.len() + i.value.len())
        .sum();
    Report {
        events: events.len(),
        edges: edge_stats.len(),
        findings,
        edge_stats,
        baggage_items,
        baggage_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_parser_and_edge_analysis_are_deterministic() {
        let input = b"{\"event_id\":\"a\",\"service\":\"front\",\"baggage\":[{\"key\":\"tenant\",\"value\":\"7\"}]}\n{\"event_id\":\"b\",\"service\":\"api\",\"parent_event_id\":\"a\",\"baggage\":[]}";
        let events = parse_events(&input[..], 256, 4).unwrap();
        let report = analyze(&events, &Policy::default());
        assert_eq!(report.edge_stats[0].missing, 1);
        assert_eq!(report.findings[0].code, "dropped");
        assert!(parse_events(&input[..], 32, 4).is_err());
    }
}
