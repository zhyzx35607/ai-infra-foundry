//! Baggage policy checks independent of the event parser and graph analyzer.
//!
//! Budgets are measured in UTF-8 bytes. A baggage item's wire-size estimate is
//! `key.len() + value.len()` (the `=` delimiter is common overhead and omitted).

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// A constraint applied to a baggage value when its key is present.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(default)]
pub struct ValueConstraint {
    /// Reject values whose UTF-8 byte length exceeds this limit.
    pub max_bytes: Option<usize>,
    /// Reject empty values.
    pub non_empty: bool,
    /// If set, only these exact values are accepted.
    pub allowed_values: Option<BTreeSet<String>>,
}

/// Limits and allowlist for one baggage collection.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(default)]
pub struct Policy {
    /// Keys outside this set are rejected. An empty set allows any key.
    pub allowed_keys: BTreeSet<String>,
    /// Optional key-specific value rules.
    pub value_constraints: BTreeMap<String, ValueConstraint>,
    /// Maximum number of baggage items.
    pub max_items: Option<usize>,
    /// Maximum aggregate UTF-8 bytes across keys and values.
    pub max_total_bytes: Option<usize>,
}

/// Stable, machine-readable policy finding with enough context to remediate it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PolicyFinding {
    pub code: String,
    pub key: Option<String>,
    pub observed: usize,
    pub limit: Option<usize>,
    pub message: String,
}

/// Check one baggage collection. Input order does not affect finding order.
///
/// Counts all provided entries, including disallowed keys, toward budgets: an
/// unwanted item still consumes propagation capacity and must not evade limits.
pub fn audit_items(items: &BTreeMap<String, String>, policy: &Policy) -> Vec<PolicyFinding> {
    let items: Vec<(&str, &str)> = items
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();

    let count = items.len();
    let total_bytes: usize = items
        .iter()
        .map(|(key, value)| key.len().saturating_add(value.len()))
        .fold(0, usize::saturating_add);
    let mut findings = Vec::new();

    if let Some(limit) = policy.max_items {
        if count > limit {
            findings.push(PolicyFinding {
                code: "item_count_exceeded".into(),
                key: None,
                observed: count,
                limit: Some(limit),
                message: format!("baggage has {count} items; limit is {limit}"),
            });
        }
    }
    if let Some(limit) = policy.max_total_bytes {
        if total_bytes > limit {
            findings.push(PolicyFinding {
                code: "total_bytes_exceeded".into(),
                key: None,
                observed: total_bytes,
                limit: Some(limit),
                message: format!("baggage uses {total_bytes} bytes; limit is {limit}"),
            });
        }
    }

    for (key, value) in items {
        if !policy.allowed_keys.is_empty() && !policy.allowed_keys.contains(key) {
            findings.push(PolicyFinding {
                code: "key_not_allowed".into(),
                key: Some(key.to_owned()),
                observed: key.len(),
                limit: None,
                message: format!(
                    "baggage key `{key}` is not allowlisted; remove it or add it to the policy"
                ),
            });
        }

        let Some(rule) = policy.value_constraints.get(key) else {
            continue;
        };
        if rule.non_empty && value.is_empty() {
            findings.push(PolicyFinding {
                code: "value_empty".into(),
                key: Some(key.to_owned()),
                observed: 0,
                limit: None,
                message: format!(
                    "baggage value for `{key}` is empty; provide a value or omit the key"
                ),
            });
        }
        if let Some(limit) = rule.max_bytes {
            if value.len() > limit {
                findings.push(PolicyFinding {
                    code: "value_bytes_exceeded".into(),
                    key: Some(key.to_owned()),
                    observed: value.len(),
                    limit: Some(limit),
                    message: format!(
                        "value for `{key}` uses {} bytes; limit is {limit}",
                        value.len()
                    ),
                });
            }
        }
        if let Some(allowed) = &rule.allowed_values {
            if !allowed.contains(value) {
                findings.push(PolicyFinding {
                    code: "value_not_allowed".into(),
                    key: Some(key.to_owned()),
                    observed: value.len(),
                    limit: None,
                    message: format!(
                        "value for `{key}` is outside its configured set; use an approved value"
                    ),
                });
            }
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::{audit_items, Policy, ValueConstraint};
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn enforces_allowlist_values_and_aggregate_budgets_deterministically() {
        let policy = Policy {
            allowed_keys: BTreeSet::from(["region".to_owned()]),
            value_constraints: BTreeMap::from([(
                "region".to_owned(),
                ValueConstraint {
                    max_bytes: Some(2),
                    non_empty: true,
                    allowed_values: Some(BTreeSet::from(["us".to_owned()])),
                },
            )]),
            max_items: Some(1),
            max_total_bytes: Some(4),
        };
        let findings = audit_items(
            &BTreeMap::from([
                ("secret".to_owned(), "x".to_owned()),
                ("region".to_owned(), "eu".to_owned()),
            ]),
            &policy,
        );
        let codes: Vec<_> = findings.iter().map(|f| f.code.as_str()).collect();
        assert_eq!(
            codes,
            [
                "item_count_exceeded",
                "total_bytes_exceeded",
                "value_not_allowed",
                "key_not_allowed"
            ]
        );
        assert_eq!(findings[0].observed, 2);
    }

    #[test]
    fn uses_utf8_byte_lengths_and_checks_empty_values() {
        let policy = Policy {
            value_constraints: BTreeMap::from([(
                "k".to_owned(),
                ValueConstraint {
                    max_bytes: Some(1),
                    non_empty: true,
                    allowed_values: None,
                },
            )]),
            max_total_bytes: Some(2),
            ..Policy::default()
        };
        let findings = audit_items(&BTreeMap::from([("k".to_owned(), "é".to_owned())]), &policy);
        assert_eq!(
            findings
                .iter()
                .filter(|f| f.code == "value_bytes_exceeded")
                .count(),
            1
        );
        assert_eq!(
            findings.iter().filter(|f| f.code == "value_empty").count(),
            0
        );
        assert!(findings.iter().any(|f| f.code == "total_bytes_exceeded"));
        let empty = audit_items(&BTreeMap::from([("k".to_owned(), String::new())]), &policy);
        assert_eq!(empty.iter().filter(|f| f.code == "value_empty").count(), 1);
    }
}
