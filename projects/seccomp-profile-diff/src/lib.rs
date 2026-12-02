use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_JSON_BYTES: usize = 1_048_576;
const MAX_SYSCALLS: usize = 4096;
const MAX_ARGS_PER_RULE: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Kill,
    KillThread,
    KillProcess,
    Trap,
    Errno(u32),
    Trace(u32),
    Log,
    Allow,
    Notify,
    Unknown(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub path: String,
    pub message: String,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Predicate {
    pub index: u8,
    pub op: String,
    pub value: u64,
    pub value_two: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Rule {
    pub names: Vec<String>,
    pub action: Action,
    pub args: Vec<Predicate>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Profile {
    pub default_action: Action,
    pub default_errno_ret: u32,
    pub architectures: BTreeSet<String>,
    pub rules: Vec<Rule>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    PermissionExpansion,
    PermissionRestriction,
    ArchitectureDivergence,
    IndeterminateSemantics,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub kind: FindingKind,
    pub syscall: Option<String>,
    pub architecture: Option<String>,
    pub message: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diff {
    pub equivalent: bool,
    pub findings: Vec<Finding>,
    pub unsupported: Vec<Diagnostic>,
    pub summary: BTreeMap<String, usize>,
}

pub fn parse_bounded_json(bytes: &[u8]) -> Result<Value, String> {
    if bytes.len() > MAX_JSON_BYTES {
        return Err(format!("JSON input exceeds {MAX_JSON_BYTES} byte limit"));
    }
    serde_json::from_slice(bytes).map_err(|e| format!("invalid JSON: {e}"))
}

fn action(
    value: Option<&Value>,
    errno: Option<&Value>,
    path: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Action {
    let Some(text) = value.and_then(Value::as_str) else {
        diagnostics.push(Diagnostic {
            path: path.into(),
            message: "missing or non-string action".into(),
        });
        return Action::Unknown("<missing>".into());
    };
    let parse_num = || {
        errno
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0)
    };
    match text {
        "SCMP_ACT_KILL" | "SCMP_ACT_KILL_THREAD" => Action::KillThread,
        "SCMP_ACT_KILL_PROCESS" => Action::KillProcess,
        "SCMP_ACT_TRAP" => Action::Trap,
        "SCMP_ACT_ERRNO" => Action::Errno(parse_num()),
        "SCMP_ACT_TRACE" => Action::Trace(parse_num()),
        "SCMP_ACT_LOG" => Action::Log,
        "SCMP_ACT_ALLOW" => Action::Allow,
        "SCMP_ACT_NOTIFY" => Action::Notify,
        other => {
            diagnostics.push(Diagnostic {
                path: path.into(),
                message: format!("unsupported action {other}"),
            });
            Action::Unknown(other.into())
        }
    }
}
fn arg_predicates(
    value: Option<&Value>,
    path: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<Predicate> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(args) = value.as_array() else {
        diagnostics.push(Diagnostic {
            path: path.into(),
            message: "args must be an array".into(),
        });
        return Vec::new();
    };
    let mut result = Vec::new();
    if args.len() > MAX_ARGS_PER_RULE {
        diagnostics.push(Diagnostic {
            path: path.into(),
            message: format!("more than {MAX_ARGS_PER_RULE} argument predicates"),
        });
    }
    for (i, arg) in args.iter().enumerate() {
        let p = format!("{path}[{i}]");
        let obj = match arg.as_object() {
            Some(o) => o,
            None => {
                diagnostics.push(Diagnostic {
                    path: p,
                    message: "predicate must be an object".into(),
                });
                continue;
            }
        };
        let index = obj
            .get("index")
            .and_then(Value::as_u64)
            .and_then(|n| u8::try_from(n).ok());
        let op = obj.get("op").and_then(Value::as_str);
        let val = obj.get("value").and_then(Value::as_u64);
        let val2 = obj.get("valueTwo").and_then(Value::as_u64).unwrap_or(0);
        match (index, op, val) {
            (Some(index @ 0..=5), Some(op @ ("SCMP_CMP_EQ" | "SCMP_CMP_NE" | "SCMP_CMP_LT" | "SCMP_CMP_LE" | "SCMP_CMP_GT" | "SCMP_CMP_GE" | "SCMP_CMP_MASKED_EQ")), Some(value)) => result.push(Predicate { index, op: op.into(), value, value_two: val2 }),
            _ => diagnostics.push(Diagnostic { path: p, message: "unsupported or malformed argument predicate (supported: indexes 0..5, EQ/NE/LT/LE/GT/GE/MASKED_EQ)".into() }),
        }
    }
    result.sort();
    result.dedup();
    result
}
pub fn parse_profile(value: &Value) -> Result<Profile, Vec<Diagnostic>> {
    let Some(root) = value.as_object() else {
        return Err(vec![Diagnostic {
            path: "$".into(),
            message: "profile must be an object".into(),
        }]);
    };
    let mut diagnostics = Vec::new();
    let default_action = action(
        root.get("defaultAction"),
        root.get("defaultErrnoRet"),
        "$.defaultAction",
        &mut diagnostics,
    );
    let default_errno_ret = root
        .get("defaultErrnoRet")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    let architectures = match root.get("architectures") {
        Some(Value::Array(a)) => {
            let mut values = BTreeSet::new();
            for (i, value) in a.iter().enumerate() {
                if let Some(name) = value.as_str() {
                    values.insert(name.to_owned());
                } else {
                    diagnostics.push(Diagnostic {
                        path: format!("$.architectures[{i}]"),
                        message: "architecture must be a string".into(),
                    });
                }
            }
            values
        }
        Some(_) => {
            diagnostics.push(Diagnostic {
                path: "$.architectures".into(),
                message: "architectures must be an array".into(),
            });
            BTreeSet::new()
        }
        None => BTreeSet::new(),
    };
    let mut rules = Vec::new();
    match root.get("syscalls") {
        Some(Value::Array(rows)) if rows.len() <= MAX_SYSCALLS => {
            for (i, row) in rows.iter().enumerate() {
                let path = format!("$.syscalls[{i}]");
                let Some(obj) = row.as_object() else {
                    diagnostics.push(Diagnostic {
                        path,
                        message: "syscall rule must be an object".into(),
                    });
                    continue;
                };
                let names: Vec<String> = match obj.get("names") {
                    Some(Value::Array(ns)) => {
                        let mut names = Vec::new();
                        for (j, name) in ns.iter().enumerate() {
                            if let Some(name) = name.as_str() {
                                names.push(name.to_owned());
                            } else {
                                diagnostics.push(Diagnostic {
                                    path: format!("{path}.names[{j}]"),
                                    message: "syscall name must be a string".into(),
                                });
                            }
                        }
                        names
                    }
                    _ => {
                        diagnostics.push(Diagnostic {
                            path: format!("{path}.names"),
                            message: "names must be an array of strings".into(),
                        });
                        Vec::new()
                    }
                };
                if names.is_empty() {
                    diagnostics.push(Diagnostic {
                        path: format!("{path}.names"),
                        message: "empty syscall name list".into(),
                    });
                }
                let act = match obj.get("action").and_then(Value::as_str) {
                    Some("SCMP_ACT_ERRNO") if obj.get("errnoRet").is_none() => {
                        Action::Errno(default_errno_ret)
                    }
                    _ => action(
                        obj.get("action"),
                        obj.get("errnoRet"),
                        &format!("{path}.action"),
                        &mut diagnostics,
                    ),
                };
                let args =
                    arg_predicates(obj.get("args"), &format!("{path}.args"), &mut diagnostics);
                let mut names = names;
                names.sort();
                names.dedup();
                rules.push(Rule {
                    names,
                    action: act,
                    args,
                });
            }
        }
        Some(Value::Array(_)) => diagnostics.push(Diagnostic {
            path: "$.syscalls".into(),
            message: format!("more than {MAX_SYSCALLS} rules"),
        }),
        Some(_) => diagnostics.push(Diagnostic {
            path: "$.syscalls".into(),
            message: "syscalls must be an array".into(),
        }),
        None => {}
    }
    rules.sort_by(|a, b| {
        a.names
            .cmp(&b.names)
            .then(a.args.cmp(&b.args))
            .then(a.action.cmp(&b.action))
    });
    // Unknown profile keys and rule keys can alter OCI/kernel semantics and must not be silently ignored.
    for k in root.keys() {
        if ![
            "defaultAction",
            "defaultErrnoRet",
            "architectures",
            "syscalls",
            "flags",
            "listenerPath",
            "listenerMetadata",
        ]
        .contains(&k.as_str())
        {
            diagnostics.push(Diagnostic {
                path: format!("$.{k}"),
                message: "unknown profile field".into(),
            });
        }
    }
    if root
        .get("flags")
        .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
    {
        diagnostics.push(Diagnostic {
            path: "$.flags".into(),
            message: "non-empty seccomp flags are not modeled".into(),
        });
    }
    for key in ["listenerPath", "listenerMetadata"] {
        if root.get(key).is_some_and(|v| !v.is_null()) {
            diagnostics.push(Diagnostic {
                path: format!("$.{key}"),
                message: "listener settings are not modeled".into(),
            });
        }
    }
    for (i, row) in root
        .get("syscalls")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        if let Some(obj) = row.as_object() {
            for k in obj.keys() {
                if !["names", "action", "errnoRet", "args"].contains(&k.as_str()) {
                    diagnostics.push(Diagnostic {
                        path: format!("$.syscalls[{i}].{k}"),
                        message: "unknown syscall rule field".into(),
                    });
                }
            }
        }
    }
    diagnostics.sort_by(|a, b| a.path.cmp(&b.path).then(a.message.cmp(&b.message)));
    Ok(Profile {
        default_action,
        default_errno_ret,
        architectures,
        rules,
        diagnostics,
    })
}
fn allowed(a: &Action) -> Option<bool> {
    match a {
        Action::Allow => Some(true),
        Action::Errno(_)
        | Action::Kill
        | Action::KillThread
        | Action::KillProcess
        | Action::Trap => Some(false),
        _ => None,
    }
}
fn effective(profile: &Profile, syscall: &str) -> Result<Action, ()> {
    let mut matching: Vec<&Rule> = profile
        .rules
        .iter()
        .filter(|r| r.names.iter().any(|n| n == syscall))
        .collect();
    if matching.is_empty() {
        return Ok(profile.default_action.clone());
    }
    // OCI seccomp evaluates rules by action precedence, not array order. For same-precedence differing actions,
    // argument combinations require full BPF reasoning; conservatively report indeterminate.
    let best = matching
        .iter()
        .map(|r| precedence(&r.action))
        .min()
        .unwrap_or(99);
    matching.retain(|r| precedence(&r.action) == best);
    let acts: BTreeSet<Action> = matching.iter().map(|r| r.action.clone()).collect();
    if acts.len() != 1 || matching.iter().any(|r| !r.args.is_empty()) {
        return Err(());
    }
    Ok(matching[0].action.clone())
}
fn precedence(a: &Action) -> u8 {
    match a {
        Action::Kill | Action::KillThread => 1,
        Action::KillProcess => 0,
        Action::Trap => 2,
        Action::Errno(_) => 3,
        Action::Trace(_) => 5,
        Action::Notify => 4,
        Action::Allow => 7,
        Action::Log => 6,
        Action::Unknown(_) => 99,
    }
}
fn syscall_rules(profile: &Profile, syscall: &str) -> Vec<Rule> {
    profile
        .rules
        .iter()
        .filter(|r| r.names.iter().any(|n| n == syscall))
        .cloned()
        .collect()
}
pub fn diff(before: &Profile, after: &Profile) -> Diff {
    let mut findings = Vec::new();
    if before.default_action != after.default_action {
        match (allowed(&before.default_action), allowed(&after.default_action)) {
            (Some(false), Some(true)) => findings.push(Finding { kind: FindingKind::PermissionExpansion, syscall: None, architecture: None, message: format!("default action changes from {:?} to {:?} for syscalls without a matching rule", before.default_action, after.default_action) }),
            (Some(true), Some(false)) => findings.push(Finding { kind: FindingKind::PermissionRestriction, syscall: None, architecture: None, message: format!("default action changes from {:?} to {:?} for syscalls without a matching rule", before.default_action, after.default_action) }),
            _ => findings.push(Finding { kind: FindingKind::IndeterminateSemantics, syscall: None, architecture: None, message: format!("default action changes from {:?} to {:?} with unsupported permission semantics", before.default_action, after.default_action) }),
        }
    }
    let arch_union: BTreeSet<String> = before
        .architectures
        .union(&after.architectures)
        .cloned()
        .collect();
    for arch in &arch_union {
        if before.architectures.contains(arch) != after.architectures.contains(arch) {
            findings.push(Finding {
                kind: FindingKind::ArchitectureDivergence,
                syscall: None,
                architecture: Some(arch.clone()),
                message: if after.architectures.contains(arch) {
                    "architecture is covered only by after profile"
                } else {
                    "architecture is covered only by before profile"
                }
                .into(),
            });
        }
    }
    let mut names = BTreeSet::new();
    for r in before.rules.iter().chain(after.rules.iter()) {
        names.extend(r.names.iter().cloned());
    }
    for name in &names {
        match (effective(before, name), effective(after, name)) {
            (Ok(a), Ok(b)) if a == b => {},
            (Ok(a), Ok(b)) => match (allowed(&a), allowed(&b)) {
                (Some(false), Some(true)) => findings.push(Finding { kind: FindingKind::PermissionExpansion, syscall: Some(name.clone()), architecture: None, message: format!("effective action changes from {a:?} to {b:?}") }),
                (Some(true), Some(false)) => findings.push(Finding { kind: FindingKind::PermissionRestriction, syscall: Some(name.clone()), architecture: None, message: format!("effective action changes from {a:?} to {b:?}") }),
                _ => findings.push(Finding { kind: FindingKind::IndeterminateSemantics, syscall: Some(name.clone()), architecture: None, message: format!("action change {a:?} to {b:?} has unsupported or non-binary permission semantics") }),
            },
            _ if syscall_rules(before, name) == syscall_rules(after, name) && before.default_action == after.default_action => {},
            _ => findings.push(Finding { kind: FindingKind::IndeterminateSemantics, syscall: Some(name.clone()), architecture: None, message: "overlapping argument predicates or action precedence prevent exact classification".into() }),
        }
    }
    for d in before.diagnostics.iter().chain(after.diagnostics.iter()) {
        findings.push(Finding {
            kind: FindingKind::IndeterminateSemantics,
            syscall: None,
            architecture: None,
            message: format!("{}: {}", d.path, d.message),
        });
    }
    findings.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then(a.architecture.cmp(&b.architecture))
            .then(a.syscall.cmp(&b.syscall))
            .then(a.message.cmp(&b.message))
    });
    let mut summary = BTreeMap::new();
    for k in [
        "permission_expansion",
        "permission_restriction",
        "architecture_divergence",
        "indeterminate_semantics",
    ] {
        summary.insert(
            k.into(),
            findings
                .iter()
                .filter(|f| match f.kind {
                    FindingKind::PermissionExpansion => k == "permission_expansion",
                    FindingKind::PermissionRestriction => k == "permission_restriction",
                    FindingKind::ArchitectureDivergence => k == "architecture_divergence",
                    FindingKind::IndeterminateSemantics => k == "indeterminate_semantics",
                })
                .count(),
        );
    }
    let equivalent = findings.is_empty()
        && before.diagnostics.is_empty()
        && after.diagnostics.is_empty()
        && before.default_action == after.default_action
        && before.architectures == after.architectures
        && names.iter().all(
            |name| match (effective(before, name), effective(after, name)) {
                (Ok(a), Ok(b)) => a == b,
                (Err(()), Err(())) => syscall_rules(before, name) == syscall_rules(after, name),
                _ => false,
            },
        );
    Diff {
        equivalent,
        findings,
        unsupported: before
            .diagnostics
            .iter()
            .chain(after.diagnostics.iter())
            .cloned()
            .collect(),
        summary,
    }
}
