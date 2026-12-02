use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub mod syscalls;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Allow,
    Errno,
    Kill,
    KillProcess,
    KillThread,
    Trap,
    Log,
    Trace,
}
impl Action {
    fn oci(self) -> &'static str {
        match self {
            Self::Allow => "SCMP_ACT_ALLOW",
            Self::Errno => "SCMP_ACT_ERRNO",
            Self::Kill => "SCMP_ACT_KILL",
            Self::KillProcess => "SCMP_ACT_KILL_PROCESS",
            Self::KillThread => "SCMP_ACT_KILL_THREAD",
            Self::Trap => "SCMP_ACT_TRAP",
            Self::Log => "SCMP_ACT_LOG",
            Self::Trace => "SCMP_ACT_TRACE",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Operator {
    NotEqual,
    LessThan,
    LessEqual,
    EqualTo,
    GreaterEqual,
    GreaterThan,
    MaskedEqual,
}
impl Operator {
    fn oci(self) -> &'static str {
        match self {
            Self::NotEqual => "SCMP_CMP_NE",
            Self::LessThan => "SCMP_CMP_LT",
            Self::LessEqual => "SCMP_CMP_LE",
            Self::EqualTo => "SCMP_CMP_EQ",
            Self::GreaterEqual => "SCMP_CMP_GE",
            Self::GreaterThan => "SCMP_CMP_GT",
            Self::MaskedEqual => "SCMP_CMP_MASKED_EQ",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Predicate {
    pub index: u8,
    pub op: Operator,
    pub value: u64,
    #[serde(default)]
    pub value_two: Option<u64>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub groups: Vec<String>,
    pub action: Action,
    #[serde(default)]
    pub errno: Option<u16>,
    #[serde(default)]
    pub args: Vec<Predicate>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub default_action: Action,
    pub architectures: Vec<syscalls::Architecture>,
    #[serde(default)]
    pub default_errno: Option<u16>,
    pub rules: Vec<Rule>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub message: String,
}
impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct OciProfile {
    #[serde(rename = "defaultAction")]
    default_action: String,
    #[serde(rename = "defaultErrnoRet", skip_serializing_if = "Option::is_none")]
    default_errno_ret: Option<u16>,
    architectures: Vec<String>,
    syscalls: Vec<OciRule>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProfileSummary {
    pub default_action: String,
    pub architectures: Vec<String>,
    pub syscall_count: usize,
    pub allow_count: usize,
    pub deny_count: usize,
    pub filtered_count: usize,
}

/// Validate the relevant OCI seccomp structure and summarize its effective rule shape.
pub fn inspect_profile(input: &str) -> Result<ProfileSummary, Vec<Diagnostic>> {
    let value: serde_json::Value =
        serde_json::from_str(input).map_err(|e| vec![diag("PROFILE_PARSE", e.to_string())])?;
    let Some(default_action) = value.get("defaultAction").and_then(|v| v.as_str()) else {
        return Err(vec![diag(
            "INVALID_PROFILE",
            "missing string defaultAction",
        )]);
    };
    if !valid_oci_action(default_action) {
        return Err(vec![diag(
            "INVALID_PROFILE",
            format!("unknown defaultAction {default_action:?}"),
        )]);
    }
    let Some(architectures) = value.get("architectures").and_then(|v| v.as_array()) else {
        return Err(vec![diag("INVALID_PROFILE", "missing architectures array")]);
    };
    if architectures.is_empty() {
        return Err(vec![diag(
            "INVALID_PROFILE",
            "architectures must not be empty",
        )]);
    }
    let mut arch_names = BTreeSet::new();
    for arch in architectures {
        match arch.as_str() {
            Some("SCMP_ARCH_X86_64" | "SCMP_ARCH_AARCH64" | "SCMP_ARCH_X86") => {
                arch_names.insert(arch.as_str().unwrap().to_string());
            }
            _ => {
                return Err(vec![diag(
                    "INVALID_PROFILE",
                    "unknown or non-string architecture",
                )])
            }
        }
    }
    if arch_names.len() != architectures.len() {
        return Err(vec![diag("INVALID_PROFILE", "duplicate architecture")]);
    }
    let Some(rules) = value.get("syscalls").and_then(|v| v.as_array()) else {
        return Err(vec![diag("INVALID_PROFILE", "missing syscalls array")]);
    };
    let (mut allows, mut denies, mut filtered) = (0, 0, 0);
    for rule in rules {
        let Some(action) = rule.get("action").and_then(|v| v.as_str()) else {
            return Err(vec![diag(
                "INVALID_PROFILE",
                "syscall rule missing string action",
            )]);
        };
        if !valid_oci_action(action) {
            return Err(vec![diag(
                "INVALID_PROFILE",
                format!("unknown syscall action {action:?}"),
            )]);
        }
        let Some(names) = rule.get("names").and_then(|v| v.as_array()) else {
            return Err(vec![diag(
                "INVALID_PROFILE",
                "syscall rule missing names array",
            )]);
        };
        if names.is_empty() || names.iter().any(|n| n.as_str().is_none()) {
            return Err(vec![diag(
                "INVALID_PROFILE",
                "syscall names must be non-empty strings",
            )]);
        }
        let arg_count = match rule.get("args") {
            None => 0,
            Some(v) => match v.as_array() {
                Some(a) => a.len(),
                None => return Err(vec![diag("INVALID_PROFILE", "args must be an array")]),
            },
        };
        let count = names.len();
        if action == "SCMP_ACT_ALLOW" {
            allows += count;
        } else {
            denies += count;
        }
        if arg_count > 0 {
            filtered += count;
        }
    }
    Ok(ProfileSummary {
        default_action: default_action.into(),
        architectures: arch_names.into_iter().collect(),
        syscall_count: rules
            .iter()
            .map(|r| r["names"].as_array().map_or(0, Vec::len))
            .sum(),
        allow_count: allows,
        deny_count: denies,
        filtered_count: filtered,
    })
}

fn valid_oci_action(action: &str) -> bool {
    matches!(
        action,
        "SCMP_ACT_ALLOW"
            | "SCMP_ACT_ERRNO"
            | "SCMP_ACT_KILL"
            | "SCMP_ACT_KILL_PROCESS"
            | "SCMP_ACT_KILL_THREAD"
            | "SCMP_ACT_TRAP"
            | "SCMP_ACT_LOG"
            | "SCMP_ACT_TRACE"
    )
}
#[derive(Clone, Debug, Serialize)]
struct OciRule {
    names: Vec<String>,
    action: String,
    #[serde(rename = "errnoRet", skip_serializing_if = "Option::is_none")]
    errno_ret: Option<u16>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    args: Vec<OciPredicate>,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
struct OciPredicate {
    index: u8,
    op: String,
    value: u64,
    #[serde(rename = "valueTwo", skip_serializing_if = "Option::is_none")]
    value_two: Option<u64>,
}

pub fn parse(input: &str) -> Result<Policy, Vec<Diagnostic>> {
    serde_json::from_str(input).map_err(|e| {
        vec![Diagnostic {
            code: "POLICY_PARSE",
            message: e.to_string(),
        }]
    })
}

pub fn compile(policy: &Policy) -> Result<OciProfile, Vec<Diagnostic>> {
    compile_analyzed(policy).map(|(profile, _)| profile)
}

/// Compile while retaining non-fatal policy-gap diagnostics for review.
pub fn compile_analyzed(policy: &Policy) -> Result<(OciProfile, Vec<Diagnostic>), Vec<Diagnostic>> {
    let mut errors = Vec::new();
    if policy.architectures.is_empty() {
        errors.push(diag(
            "NO_ARCHITECTURES",
            "at least one architecture is required",
        ));
    }
    let unique_arch: BTreeSet<_> = policy.architectures.iter().copied().collect();
    if unique_arch.len() != policy.architectures.len() {
        errors.push(diag(
            "DUPLICATE_ARCHITECTURE",
            "architecture target is repeated",
        ));
    }
    validate_action(
        policy.default_action,
        policy.default_errno,
        "default_action",
        &mut errors,
    );
    let mut expanded: BTreeMap<String, (Action, Option<u16>, Vec<OciPredicate>)> = BTreeMap::new();
    for (ri, r) in policy.rules.iter().enumerate() {
        let where_ = format!("rules[{ri}]");
        validate_action(r.action, r.errno, &where_, &mut errors);
        if r.names.is_empty() && r.groups.is_empty() {
            errors.push(diag(
                "EMPTY_RULE",
                format!("{where_} has no syscall names or groups"),
            ));
        }
        for p in &r.args {
            validate_predicate(p, &where_, &mut errors);
        }
        let mut names = BTreeSet::new();
        for n in &r.names {
            names.insert(n.clone());
        }
        for g in &r.groups {
            match syscalls::group(g) {
                Some(ns) => names.extend(ns.iter().map(|n| n.to_string())),
                None => errors.push(diag(
                    "UNKNOWN_GROUP",
                    format!("{where_} references unknown group {g:?}"),
                )),
            }
        }
        for name in names {
            for arch in &unique_arch {
                if syscalls::resolve(*arch, &name).is_none() {
                    errors.push(diag(
                        if syscalls::known(&name) {
                            "UNSUPPORTED_SYSCALL"
                        } else {
                            "UNKNOWN_SYSCALL"
                        },
                        if syscalls::known(&name) {
                            format!("{name:?} is not supported on {}", arch.oci())
                        } else {
                            format!("{name:?} is not in the syscall database")
                        },
                    ));
                }
            }
            let args = r
                .args
                .iter()
                .map(|p| OciPredicate {
                    index: p.index,
                    op: p.op.oci().to_string(),
                    value: p.value,
                    value_two: p.value_two,
                })
                .collect::<Vec<_>>();
            let errno = if r.action == Action::Errno {
                Some(r.errno.unwrap_or(1))
            } else {
                None
            };
            match expanded.get(&name) {
                Some(prev) if *prev != (r.action, errno, args.clone()) => errors.push(diag(
                    "CONFLICTING_RULE",
                    format!("syscall {name:?} has conflicting rules"),
                )),
                _ => {
                    expanded.insert(name, (r.action, errno, args));
                }
            }
        }
    }
    let mut warnings = Vec::new();
    for name in expanded.keys() {
        if let Some((a, _, _)) = expanded.get(name) {
            if *a == policy.default_action {
                warnings.push(diag(
                    "UNREACHABLE_RULE",
                    format!("rule for {name:?} repeats the default action"),
                ));
            }
        }
    }
    if policy.default_action == Action::Allow {
        warnings.push(diag(
            "BROAD_DEFAULT_ALLOW",
            "default action allows every syscall",
        ));
    }
    if policy.default_action == Action::Errno { /* expected restrictive baseline */ }
    for (name, (action, _, args)) in &expanded {
        if *action == Action::Allow && args.is_empty() {
            warnings.push(diag(
                "BROAD_ALLOW",
                format!("unconditional allow for {name:?}"),
            ));
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut syscalls = Vec::new();
    for (name, (action, errno, args)) in expanded {
        syscalls.push(OciRule {
            names: vec![name],
            action: action.oci().into(),
            errno_ret: errno,
            args,
        });
    }
    let architectures = unique_arch
        .into_iter()
        .map(|a| a.oci().to_string())
        .collect();
    let mut profile = OciProfile {
        default_action: policy.default_action.oci().into(),
        default_errno_ret: if policy.default_action == Action::Errno {
            Some(policy.default_errno.unwrap_or(1))
        } else {
            None
        },
        architectures,
        syscalls,
    };
    profile.syscalls.sort_by(|a, b| a.names.cmp(&b.names));
    warnings.sort_by(|a, b| (a.code, &a.message).cmp(&(b.code, &b.message)));
    Ok((profile, warnings))
}
fn diag(code: &'static str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        code,
        message: message.into(),
    }
}
fn validate_action(a: Action, errno: Option<u16>, where_: &str, e: &mut Vec<Diagnostic>) {
    if a == Action::Errno {
        if errno.unwrap_or(1) == 0 || errno.unwrap_or(1) > 4095 {
            e.push(diag(
                "INVALID_ERRNO",
                format!("{where_} errno must be in 1..=4095"),
            ));
        }
    } else if errno.is_some() {
        e.push(diag(
            "UNEXPECTED_ERRNO",
            format!("{where_} sets errno for a non-errno action"),
        ));
    }
}
fn validate_predicate(p: &Predicate, where_: &str, e: &mut Vec<Diagnostic>) {
    if p.index > 5 {
        e.push(diag(
            "INVALID_ARG_INDEX",
            format!("{where_} argument index must be 0..=5"),
        ));
    }
    if (p.op == Operator::MaskedEqual) != p.value_two.is_some() {
        e.push(diag(
            "INVALID_PREDICATE",
            format!("{where_} MASKED_EQ requires value_two and other operators forbid it"),
        ));
    }
}

pub fn inspect(profile: &OciProfile) -> String {
    serde_json::to_string_pretty(profile).expect("serializable OCI profile")
}

#[cfg(test)]
mod tests {
    use super::*;
    const VALID: &str = r#"{"default_action":"errno","architectures":["x86_64"],"rules":[{"names":["read","write"],"action":"allow"}]}"#;
    #[test]
    fn deterministic_and_fail_closed() {
        let p = parse(VALID).unwrap();
        let a = inspect(&compile(&p).unwrap());
        let b = inspect(&compile(&p).unwrap());
        assert_eq!(a, b);
        let bad=parse(r#"{"default_action":"errno","architectures":["x86_64"],"rules":[{"names":["not_a_syscall"],"action":"allow"}]}"#).unwrap();
        assert!(compile(&bad).is_err());
    }
    #[test]
    fn predicate_validation() {
        let p=parse(r#"{"default_action":"errno","architectures":["x86_64"],"rules":[{"names":["read"],"action":"allow","args":[{"index":6,"op":"equal_to","value":0}]}]}"#).unwrap();
        assert!(compile(&p).is_err());
    }

    #[test]
    fn analysis_reports_gaps_and_architecture_conflicts() {
        let broad = parse(r#"{"default_action":"errno","architectures":["x86_64"],"rules":[{"names":["read"],"action":"allow"},{"names":["write"],"action":"errno"}]}"#).unwrap();
        let (_, warnings) = compile_analyzed(&broad).unwrap();
        let codes: BTreeSet<_> = warnings.iter().map(|d| d.code).collect();
        assert!(codes.contains("BROAD_ALLOW"));
        assert!(codes.contains("UNREACHABLE_RULE"));

        let unsupported = parse(r#"{"default_action":"errno","architectures":["x86_64","aarch64"],"rules":[{"names":["open"],"action":"allow"}]}"#).unwrap();
        assert!(compile(&unsupported)
            .unwrap_err()
            .iter()
            .any(|d| d.code == "UNSUPPORTED_SYSCALL"));

        let conflict = parse(r#"{"default_action":"errno","architectures":["x86_64"],"rules":[{"names":["read"],"action":"allow"},{"names":["read"],"action":"errno"}]}"#).unwrap();
        assert!(compile(&conflict)
            .unwrap_err()
            .iter()
            .any(|d| d.code == "CONFLICTING_RULE"));
    }
}
