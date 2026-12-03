use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Input {
    pub schema_version: u32,
    pub consumers: Vec<Consumer>,
    pub keys: Vec<Key>,
    pub rotation: Rotation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Consumer {
    pub id: String,
    pub propagation_ms: u64,
    pub overlap_budget: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Key {
    pub id: String,
    pub valid_from_ms: u64,
    pub valid_until_ms: u64,
    pub consumers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rotation {
    pub retiring_key: String,
    pub replacement_key: String,
    pub activate_not_before_ms: u64,
    pub activate_not_after_ms: u64,
    pub retire_not_before_ms: u64,
    pub retire_not_after_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Window {
    pub key_id: String,
    pub activate_ms: u64,
    pub retire_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub consumer: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub schema_version: u32,
    pub valid: bool,
    pub plan: Vec<Window>,
    pub diagnostics: Vec<Diagnostic>,
}

fn diag(code: &str, message: impl Into<String>, consumer: Option<&str>, out: &mut Vec<Diagnostic>) {
    out.push(Diagnostic {
        code: code.into(),
        message: message.into(),
        consumer: consumer.map(str::to_owned),
    });
}

pub fn plan(input: &Input) -> Report {
    let mut diagnostics = Vec::new();
    let mut schedule = Vec::new();
    if input.schema_version != 1 {
        diag(
            "UNSUPPORTED_VERSION",
            "schema_version must be 1",
            None,
            &mut diagnostics,
        );
    }
    let consumers: BTreeMap<_, _> = input.consumers.iter().map(|c| (c.id.as_str(), c)).collect();
    let keys: BTreeMap<_, _> = input.keys.iter().map(|k| (k.id.as_str(), k)).collect();
    if consumers.len() != input.consumers.len() || keys.len() != input.keys.len() {
        diag(
            "DUPLICATE_ID",
            "consumer and key identifiers must be unique",
            None,
            &mut diagnostics,
        );
    }
    for c in &input.consumers {
        if c.id.is_empty() || c.overlap_budget == 0 {
            diag(
                "INVALID_CONSTRAINT",
                format!(
                    "consumer {} must have an id and positive overlap_budget",
                    c.id
                ),
                Some(&c.id),
                &mut diagnostics,
            );
        }
    }
    for k in &input.keys {
        if k.id.is_empty() || k.valid_from_ms >= k.valid_until_ms {
            diag(
                "INVALID_INTERVAL",
                format!(
                    "key {} must have a nonempty half-open validity interval",
                    k.id
                ),
                None,
                &mut diagnostics,
            );
        }
        for id in &k.consumers {
            if !consumers.contains_key(id.as_str()) {
                diag(
                    "UNKNOWN_CONSUMER",
                    format!("key {} references unknown consumer {}", k.id, id),
                    None,
                    &mut diagnostics,
                );
            }
        }
    }
    // Existing intervals are also checked as supplied: this catches a pre-existing
    // uncovered region even when the requested activation window cannot bridge it.
    for c in &input.consumers {
        let mut intervals: Vec<_> = input
            .keys
            .iter()
            .filter(|k| k.consumers.contains(&c.id) && k.valid_from_ms < k.valid_until_ms)
            .map(|k| (k.valid_from_ms, k.valid_until_ms))
            .collect();
        intervals.sort_unstable();
        if let Some((_, mut covered_until)) = intervals.first().copied() {
            for (start, end) in intervals.iter().copied().skip(1) {
                if start > covered_until {
                    diag(
                        "COVERAGE_GAP",
                        format!("no supplied key is valid on [{covered_until}, {start}) ms"),
                        Some(&c.id),
                        &mut diagnostics,
                    );
                    break;
                }
                covered_until = covered_until.max(end);
            }
        }
    }
    let r = &input.rotation;
    let old = keys.get(r.retiring_key.as_str());
    let new = keys.get(r.replacement_key.as_str());
    if old.is_none() || new.is_none() || r.retiring_key == r.replacement_key {
        diag(
            "UNKNOWN_KEY",
            "rotation must reference two distinct keys present in keys",
            None,
            &mut diagnostics,
        );
    }
    if r.activate_not_before_ms > r.activate_not_after_ms
        || r.retire_not_before_ms > r.retire_not_after_ms
    {
        diag(
            "UNSATISFIABLE_TIMING",
            "activation or retirement window is reversed",
            None,
            &mut diagnostics,
        );
    }
    if let (Some(old), Some(new)) = (old, new) {
        let shared: BTreeSet<_> = old
            .consumers
            .iter()
            .filter(|id| new.consumers.contains(id))
            .cloned()
            .collect();
        let activate = r.activate_not_before_ms.max(new.valid_from_ms);
        let mut retire = r.retire_not_before_ms.max(old.valid_from_ms);
        for id in &shared {
            if let Some(c) = consumers.get(id.as_str()) {
                retire = retire.max(activate.saturating_add(c.propagation_ms));
            }
        }
        let latest_retire = r.retire_not_after_ms.min(old.valid_until_ms);
        if activate > r.activate_not_after_ms
            || activate >= new.valid_until_ms
            || retire > latest_retire
            || retire < activate
        {
            diag(
                "UNSATISFIABLE_TIMING",
                "no activation and retirement pair satisfies validity and timing bounds",
                None,
                &mut diagnostics,
            );
        } else {
            schedule.push(Window {
                key_id: new.id.clone(),
                activate_ms: activate,
                retire_ms: new.valid_until_ms,
            });
            schedule.push(Window {
                key_id: old.id.clone(),
                activate_ms: old.valid_from_ms,
                retire_ms: retire,
            });
            for id in shared {
                if let Some(c) = consumers.get(id.as_str()) {
                    let starts = input
                        .keys
                        .iter()
                        .filter(|k| k.consumers.contains(&id) && k.id != old.id && k.id != new.id)
                        .map(|k| k.valid_from_ms)
                        .chain(std::iter::once(activate))
                        .collect::<Vec<_>>();
                    let ends = input
                        .keys
                        .iter()
                        .filter(|k| k.consumers.contains(&id) && k.id != old.id && k.id != new.id)
                        .map(|k| k.valid_until_ms)
                        .chain(std::iter::once(new.valid_until_ms))
                        .chain(std::iter::once(retire))
                        .collect::<Vec<_>>();
                    let mut times = BTreeSet::new();
                    for t in starts.iter().chain(ends.iter()) {
                        times.insert(*t);
                    }
                    for t in times {
                        let count = input
                            .keys
                            .iter()
                            .filter(|k| {
                                k.consumers.contains(&id)
                                    && k.id != old.id
                                    && k.id != new.id
                                    && k.valid_from_ms <= t
                                    && t < k.valid_until_ms
                            })
                            .count()
                            + usize::from(activate <= t && t < new.valid_until_ms)
                            + usize::from(old.valid_from_ms <= t && t < retire);
                        if count > c.overlap_budget {
                            diag(
                                "OVERLAP_BUDGET_EXCEEDED",
                                format!(
                                    "{} keys are simultaneously valid at {} ms (budget {})",
                                    count, t, c.overlap_budget
                                ),
                                Some(&id),
                                &mut diagnostics,
                            );
                            break;
                        }
                    }
                    let mut events: Vec<(u64, i32)> = input
                        .keys
                        .iter()
                        .filter(|k| k.consumers.contains(&id) && k.id != old.id && k.id != new.id)
                        .flat_map(|k| [(k.valid_from_ms, 1), (k.valid_until_ms, -1)])
                        .collect();
                    events.extend([
                        (old.valid_from_ms, 1),
                        (retire, -1),
                        (activate, 1),
                        (new.valid_until_ms, -1),
                    ]);
                    events.sort_by_key(|(t, delta)| (*t, *delta));
                    let mut active = 0_i32;
                    let mut previous = None;
                    for (t, delta) in events {
                        if let Some(p) = previous {
                            if p < t && active == 0 {
                                diag(
                                    "COVERAGE_GAP",
                                    format!("no valid key on [{p}, {t}) ms"),
                                    Some(&id),
                                    &mut diagnostics,
                                );
                                break;
                            }
                        }
                        active += delta;
                        previous = Some(t);
                    }
                }
            }
        }
    }
    schedule.sort_by(|a, b| a.key_id.cmp(&b.key_id));
    diagnostics.sort_by(|a, b| {
        (&a.code, &a.consumer, &a.message).cmp(&(&b.code, &b.consumer, &b.message))
    });
    Report {
        schema_version: 1,
        valid: diagnostics.is_empty(),
        plan: schedule,
        diagnostics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Input {
        Input {
            schema_version: 1,
            consumers: vec![Consumer {
                id: "api".into(),
                propagation_ms: 20,
                overlap_budget: 2,
            }],
            keys: vec![
                Key {
                    id: "old".into(),
                    valid_from_ms: 0,
                    valid_until_ms: 100,
                    consumers: vec!["api".into()],
                },
                Key {
                    id: "new".into(),
                    valid_from_ms: 0,
                    valid_until_ms: 200,
                    consumers: vec!["api".into()],
                },
            ],
            rotation: Rotation {
                retiring_key: "old".into(),
                replacement_key: "new".into(),
                activate_not_before_ms: 40,
                activate_not_after_ms: 60,
                retire_not_before_ms: 50,
                retire_not_after_ms: 90,
            },
        }
    }
    #[test]
    fn stages_with_propagation_before_retirement() {
        let r = plan(&fixture());
        assert!(r.valid);
        assert_eq!(
            r.plan.iter().find(|w| w.key_id == "old").unwrap().retire_ms,
            60
        );
    }
    #[test]
    fn reports_gap_and_overlap_codes() {
        let mut i = fixture();
        i.rotation.retire_not_before_ms = 80;
        i.consumers[0].overlap_budget = 1;
        let r = plan(&i);
        assert!(r
            .diagnostics
            .iter()
            .any(|d| d.code == "OVERLAP_BUDGET_EXCEEDED"));
        i.keys[0].valid_until_ms = 50;
        i.keys[1].valid_from_ms = 100;
        i.rotation.activate_not_before_ms = 100;
        i.rotation.retire_not_before_ms = 40;
        i.rotation.retire_not_after_ms = 50;
        let r = plan(&i);
        assert!(r.diagnostics.iter().any(|d| d.code == "COVERAGE_GAP"));
    }
}
