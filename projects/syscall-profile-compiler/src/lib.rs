use serde::{Deserialize, Serialize};
use std::io::{BufRead, Read};

pub const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_RULES: usize = 10_000;
pub const MAX_TRACE_RECORDS: usize = 100_000;
pub const MAX_SYSCALL_NAME: usize = 64;
pub const MAX_ARGUMENT_INDEX: u8 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Allow,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Predicate {
    Eq { arg: u8, value: u64 },
    MaskedEq { arg: u8, mask: u64, value: u64 },
    Range { arg: u8, min: u64, max: u64 },
}

impl Predicate {
    fn validate(&self) -> Result<(), String> {
        match *self {
            Predicate::Eq { arg, .. } if arg > MAX_ARGUMENT_INDEX => {
                Err(format!("argument index {arg} exceeds {MAX_ARGUMENT_INDEX}"))
            }
            Predicate::MaskedEq { arg, mask, value } => {
                if arg > MAX_ARGUMENT_INDEX {
                    return Err(format!("argument index {arg} exceeds {MAX_ARGUMENT_INDEX}"));
                }
                if mask == 0 {
                    return Err("masked_eq mask must be nonzero".into());
                }
                if value & !mask != 0 {
                    return Err("masked_eq value has bits outside mask".into());
                }
                Ok(())
            }
            Predicate::Range { arg, min, max } => {
                if arg > MAX_ARGUMENT_INDEX {
                    return Err(format!("argument index {arg} exceeds {MAX_ARGUMENT_INDEX}"));
                }
                if min > max {
                    return Err("range min exceeds max".into());
                }
                Ok(())
            }
            Predicate::Eq { .. } => Ok(()),
        }
    }
    fn matches(&self, args: &[u64; 6]) -> bool {
        match *self {
            Predicate::Eq { arg, value } => args[arg as usize] == value,
            Predicate::MaskedEq { arg, mask, value } => args[arg as usize] & mask == value,
            Predicate::Range { arg, min, max } => (min..=max).contains(&args[arg as usize]),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub syscall: String,
    pub action: Action,
    #[serde(default)]
    pub predicates: Vec<Predicate>,
    pub provenance: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub version: u8,
    pub default: Action,
    pub rules: Vec<Rule>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraceRecord {
    pub syscall: String,
    #[serde(default)]
    pub args: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Decision {
    Allow {
        rule_index: usize,
        syscall: String,
        explanation: String,
    },
    Deny {
        rule_index: usize,
        syscall: String,
        explanation: String,
    },
    Unmatched {
        syscall: String,
        explanation: String,
    },
}

#[derive(Debug, Serialize)]
pub struct Compiled {
    pub policy: Policy,
    pub original_rule_count: usize,
    pub normalized_rule_count: usize,
    pub removed_rule_count: usize,
    pub reduction_percent: f64,
    pub provenance: Vec<RuleProvenance>,
}

#[derive(Debug, Serialize)]
pub struct RuleProvenance {
    pub output_index: usize,
    pub sources: Vec<String>,
}

fn validate_syscall(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > MAX_SYSCALL_NAME
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(format!("invalid syscall name {name:?}"));
    }
    Ok(())
}

fn validate_policy(policy: &Policy) -> Result<(), String> {
    if policy.version != 1 {
        return Err(format!("unsupported policy version {}", policy.version));
    }
    if policy.rules.len() > MAX_RULES {
        return Err(format!("rule count exceeds {MAX_RULES}"));
    }
    for (index, rule) in policy.rules.iter().enumerate() {
        validate_syscall(&rule.syscall).map_err(|e| format!("rule {index}: {e}"))?;
        if rule.predicates.len() > 6 {
            return Err(format!("rule {index}: more than six predicates"));
        }
        if rule.provenance.len() > 64 {
            return Err(format!("rule {index}: too many provenance entries"));
        }
        for predicate in &rule.predicates {
            predicate
                .validate()
                .map_err(|e| format!("rule {index}: {e}"))?;
        }
    }
    Ok(())
}

pub fn parse_policy<R: Read>(mut reader: R) -> Result<Policy, String> {
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err("policy input exceeds 4 MiB".into());
    }
    let policy: Policy =
        serde_json::from_slice(&bytes).map_err(|e| format!("malformed policy: {e}"))?;
    validate_policy(&policy)?;
    Ok(policy)
}

pub fn parse_trace<R: BufRead>(reader: R) -> Result<Vec<TraceRecord>, String> {
    let mut records = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line_no = index + 1;
        let line = line.map_err(|e| format!("trace line {line_no}: {e}"))?;
        if line.len() > 64 * 1024 {
            return Err(format!("trace line {line_no}: exceeds 64 KiB"));
        }
        if line.trim().is_empty() {
            continue;
        }
        if records.len() >= MAX_TRACE_RECORDS {
            return Err("trace record limit exceeded".into());
        }
        let record: TraceRecord = serde_json::from_str(&line)
            .map_err(|e| format!("trace line {line_no}: malformed record: {e}"))?;
        validate_syscall(&record.syscall).map_err(|e| format!("trace line {line_no}: {e}"))?;
        if record.args.len() > 6 {
            return Err(format!(
                "trace line {line_no}: at most six arguments are supported"
            ));
        }
        records.push(record);
    }
    Ok(records)
}

fn covers(covering: &Rule, candidate: &Rule) -> bool {
    if covering.syscall != candidate.syscall {
        return false;
    }
    candidate.predicates.iter().all(|candidate_pred| {
        covering
            .predicates
            .iter()
            .any(|cover_pred| match (cover_pred, candidate_pred) {
                (Predicate::Eq { arg: a, value: x }, Predicate::Eq { arg: b, value: y }) => {
                    a == b && x == y
                }
                (Predicate::Eq { arg: a, value: x }, Predicate::Range { arg: b, min, max }) => {
                    a == b && min == max && *min == *x
                }
                (
                    Predicate::Range {
                        arg: a,
                        min: lo,
                        max: hi,
                    },
                    Predicate::Eq { arg: b, value },
                ) => a == b && lo <= value && value <= hi,
                (
                    Predicate::Range {
                        arg: a,
                        min: lo,
                        max: hi,
                    },
                    Predicate::Range { arg: b, min, max },
                ) => a == b && lo <= min && hi >= max,
                (
                    Predicate::MaskedEq {
                        arg: a,
                        mask: ma,
                        value: va,
                    },
                    Predicate::MaskedEq {
                        arg: b,
                        mask: mb,
                        value: vb,
                    },
                ) => a == b && ma & mb == *ma && vb & ma == *va,
                (
                    Predicate::MaskedEq {
                        arg: a,
                        mask,
                        value,
                    },
                    Predicate::Eq {
                        arg: b,
                        value: exact,
                    },
                ) => a == b && exact & mask == *value,
                _ => false,
            })
    })
}

pub fn minimize(policy: Policy) -> Result<Compiled, String> {
    validate_policy(&policy)?;
    let original_rule_count = policy.rules.len();
    let mut kept: Vec<Rule> = Vec::new();
    let mut removed_sources: Vec<Vec<String>> = Vec::new();
    for rule in policy.rules {
        let mut sources = rule.provenance.clone();
        if let Some(index) = kept
            .iter()
            .position(|earlier| earlier.action == rule.action && covers(earlier, &rule))
        {
            sources.extend(kept[index].provenance.iter().cloned());
            sources.sort();
            sources.dedup();
            removed_sources.push(sources);
        } else {
            let mut normalized = rule;
            normalized
                .predicates
                .sort_by_key(|p| serde_json::to_string(p).unwrap_or_default());
            normalized.predicates.dedup();
            normalized.provenance.sort();
            normalized.provenance.dedup();
            kept.push(normalized);
        }
    }
    let normalized_rule_count = kept.len();
    let provenance = kept
        .iter()
        .enumerate()
        .map(|(output_index, rule)| RuleProvenance {
            output_index,
            sources: rule.provenance.clone(),
        })
        .collect();
    let removed_rule_count = original_rule_count - normalized_rule_count;
    let reduction_percent = if original_rule_count == 0 {
        0.0
    } else {
        removed_rule_count as f64 * 100.0 / original_rule_count as f64
    };
    Ok(Compiled {
        policy: Policy {
            version: 1,
            default: policy.default,
            rules: kept,
        },
        original_rule_count,
        normalized_rule_count,
        removed_rule_count,
        reduction_percent,
        provenance,
    })
}

pub fn evaluate(policy: &Policy, syscall: &str, args: &[u64]) -> Result<Decision, String> {
    validate_policy(policy)?;
    validate_syscall(syscall)?;
    if args.len() > 6 {
        return Err("at most six arguments are supported".into());
    }
    let mut vector = [0_u64; 6];
    vector[..args.len()].copy_from_slice(args);
    for (rule_index, rule) in policy.rules.iter().enumerate() {
        if rule.syscall == syscall
            && rule
                .predicates
                .iter()
                .all(|predicate| predicate.matches(&vector))
        {
            let explanation = format!(
                "first matching rule {rule_index} selected {:?}",
                rule.action
            );
            return Ok(match rule.action {
                Action::Allow => Decision::Allow {
                    rule_index,
                    syscall: syscall.to_owned(),
                    explanation,
                },
                Action::Deny => Decision::Deny {
                    rule_index,
                    syscall: syscall.to_owned(),
                    explanation,
                },
            });
        }
    }
    Ok(match policy.default {
        Action::Allow => Decision::Allow {
            rule_index: usize::MAX,
            syscall: syscall.to_owned(),
            explanation: "no rule matched; default action is allow".into(),
        },
        Action::Deny => Decision::Unmatched {
            syscall: syscall.to_owned(),
            explanation: "no rule matched; default deny applies".into(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rule(syscall: &str, action: Action, predicates: Vec<Predicate>, source: &str) -> Rule {
        Rule {
            syscall: syscall.into(),
            action,
            predicates,
            provenance: vec![source.into()],
        }
    }
    #[test]
    fn evaluator_explains_first_match_and_default() {
        let policy = Policy {
            version: 1,
            default: Action::Deny,
            rules: vec![rule(
                "openat",
                Action::Allow,
                vec![Predicate::MaskedEq {
                    arg: 2,
                    mask: 3,
                    value: 1,
                }],
                "observed",
            )],
        };
        assert!(matches!(
            evaluate(&policy, "openat", &[0, 0, 5]).unwrap(),
            Decision::Allow { rule_index: 0, .. }
        ));
        assert!(matches!(
            evaluate(&policy, "openat", &[0, 0, 2]).unwrap(),
            Decision::Unmatched { .. }
        ));
    }
    #[test]
    fn predicate_boundaries_and_invalid_inputs_are_checked() {
        let valid = r#"{"version":1,"default":"deny","rules":[{"syscall":"read","action":"allow","predicates":[{"op":"range","arg":5,"min":0,"max":18446744073709551615}],"provenance":[]}]}"#;
        assert!(parse_policy(valid.as_bytes()).is_ok());
        for invalid in [
            r#"{"version":1,"default":"deny","rules":[{"syscall":"read","action":"allow","predicates":[{"op":"range","arg":6,"min":0,"max":1}],"provenance":[]}]}"#,
            r#"{"version":1,"default":"deny","rules":[{"syscall":"read","action":"allow","predicates":[{"op":"masked_eq","arg":0,"mask":0,"value":0}],"provenance":[]}]}"#,
            r#"{"version":1,"default":"deny","rules":[{"syscall":"read","action":"allow","predicates":[{"op":"range","arg":0,"min":9,"max":1}],"provenance":[]}]}"#,
        ] {
            assert!(parse_policy(invalid.as_bytes()).is_err());
        }
    }
    #[test]
    fn minimization_preserves_behavior_and_removes_only_covered_rules() {
        let policy = Policy {
            version: 1,
            default: Action::Deny,
            rules: vec![
                rule(
                    "read",
                    Action::Allow,
                    vec![Predicate::Range {
                        arg: 0,
                        min: 2,
                        max: 8,
                    }],
                    "wide",
                ),
                rule(
                    "read",
                    Action::Allow,
                    vec![Predicate::Eq { arg: 0, value: 4 }],
                    "covered",
                ),
                rule(
                    "read",
                    Action::Deny,
                    vec![Predicate::Eq { arg: 0, value: 4 }],
                    "shadowed_different_action",
                ),
            ],
        };
        let minimized = minimize(policy.clone()).unwrap();
        assert_eq!(minimized.removed_rule_count, 1);
        for value in 0..=10 {
            assert_eq!(
                evaluate(&policy, "read", &[value]).unwrap(),
                evaluate(&minimized.policy, "read", &[value]).unwrap()
            );
        }
    }
}
