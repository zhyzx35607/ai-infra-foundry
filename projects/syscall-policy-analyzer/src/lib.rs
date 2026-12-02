use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_INPUT_BYTES: usize = 1_048_576;
pub const MAX_SYSCALLS: usize = 4096;
pub const MAX_RULES: usize = 4096;
pub const MAX_PREDICATES_PER_RULE: usize = 6;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Architecture {
    X86_64,
    Aarch64,
    X86,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Allow,
    Deny,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Predicate {
    Eq { arg: u8, value: u64 },
    Ne { arg: u8, value: u64 },
    MaskedEq { arg: u8, mask: u64, value: u64 },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Rule {
    pub syscall: String,
    pub action: Action,
    #[serde(default)]
    pub args: Vec<Predicate>,
    #[serde(default)]
    pub number: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Policy {
    pub architecture: Architecture,
    pub observed: Vec<String>,
    pub rules: Vec<Rule>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SyscallDecision {
    pub syscall: String,
    pub action: String,
    pub matched_rules: Vec<usize>,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub rule: Option<usize>,
    pub syscall: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub architecture: Architecture,
    pub decisions: Vec<SyscallDecision>,
    pub diagnostics: Vec<Diagnostic>,
    pub observed_count: usize,
    pub covered_count: usize,
    pub coverage_percent: f64,
    pub rule_count: usize,
    pub reachable_rule_count: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputPolicy {
    architecture: Architecture,
    observed: Vec<String>,
    rules: Vec<Rule>,
}

const X64: &[(&str, u32)] = &[
    ("read", 0),
    ("write", 1),
    ("open", 2),
    ("close", 3),
    ("stat", 4),
    ("fstat", 5),
    ("mmap", 9),
    ("mprotect", 10),
    ("munmap", 11),
    ("brk", 12),
    ("rt_sigaction", 13),
    ("rt_sigprocmask", 14),
    ("ioctl", 16),
    ("pread64", 17),
    ("pwrite64", 18),
    ("readv", 19),
    ("writev", 20),
    ("access", 21),
    ("pipe", 22),
    ("select", 23),
    ("sched_yield", 24),
    ("mremap", 25),
    ("madvise", 28),
    ("dup", 32),
    ("dup2", 33),
    ("nanosleep", 35),
    ("getpid", 39),
    ("socket", 41),
    ("connect", 42),
    ("accept", 43),
    ("sendto", 44),
    ("recvfrom", 45),
    ("sendmsg", 46),
    ("recvmsg", 47),
    ("shutdown", 48),
    ("bind", 49),
    ("listen", 50),
    ("getsockname", 51),
    ("getpeername", 52),
    ("socketpair", 53),
    ("clone", 56),
    ("fork", 57),
    ("vfork", 58),
    ("execve", 59),
    ("exit", 60),
    ("wait4", 61),
    ("kill", 62),
    ("uname", 63),
    ("fcntl", 72),
    ("fsync", 74),
    ("fdatasync", 75),
    ("getcwd", 79),
    ("chdir", 80),
    ("rename", 82),
    ("mkdir", 83),
    ("rmdir", 84),
    ("unlink", 87),
    ("readlink", 89),
    ("chmod", 90),
    ("chown", 92),
    ("umask", 95),
    ("getuid", 102),
    ("getgid", 104),
    ("setuid", 105),
    ("setgid", 106),
    ("getppid", 110),
    ("gettid", 186),
    ("futex", 202),
    ("clock_gettime", 228),
    ("exit_group", 231),
    ("openat", 257),
    ("newfstatat", 262),
    ("pselect6", 270),
    ("ppoll", 271),
    ("set_robust_list", 273),
    ("prlimit64", 302),
    ("getrandom", 318),
    (" memfd_create", 319),
    ("execveat", 322),
    ("statx", 332),
    ("rseq", 334),
    ("clone3", 435),
    ("close_range", 436),
    ("openat2", 437),
    ("faccessat2", 439),
];
const ARM: &[(&str, u32)] = &[
    ("io_setup", 0),
    ("io_destroy", 1),
    ("io_submit", 2),
    ("io_cancel", 3),
    ("io_getevents", 4),
    ("setxattr", 5),
    ("getxattr", 8),
    ("read", 63),
    ("write", 64),
    ("readv", 65),
    ("writev", 66),
    ("pread64", 67),
    ("pwrite64", 68),
    ("sendfile", 71),
    ("pselect6", 72),
    ("ppoll", 73),
    ("signalfd4", 74),
    ("readlinkat", 78),
    ("newfstatat", 79),
    ("fstat", 80),
    ("exit", 93),
    ("exit_group", 94),
    ("set_tid_address", 96),
    ("futex", 98),
    ("nanosleep", 101),
    ("clock_gettime", 113),
    ("sched_yield", 124),
    ("kill", 129),
    ("uname", 160),
    ("getpid", 172),
    ("getuid", 174),
    ("getgid", 176),
    ("getppid", 173),
    ("gettid", 178),
    ("socket", 198),
    ("socketpair", 199),
    ("bind", 200),
    ("listen", 201),
    ("accept", 202),
    ("connect", 203),
    ("getsockname", 204),
    ("getpeername", 205),
    ("sendto", 206),
    ("recvfrom", 207),
    ("shutdown", 210),
    ("execve", 221),
    ("mmap", 222),
    ("mprotect", 226),
    ("munmap", 215),
    ("openat", 56),
    ("close", 57),
    ("readlink", 78),
    ("clone", 220),
    ("wait4", 260),
    ("getrandom", 278),
    ("execveat", 281),
    ("statx", 291),
    ("rseq", 293),
    ("clone3", 435),
    ("close_range", 436),
    ("openat2", 437),
    ("faccessat2", 439),
];
const X86: &[(&str, u32)] = &[
    ("read", 3),
    ("write", 4),
    ("open", 5),
    ("close", 6),
    ("stat", 106),
    ("fstat", 108),
    ("mmap", 90),
    ("mprotect", 125),
    ("munmap", 91),
    ("brk", 45),
    ("ioctl", 54),
    ("pread64", 180),
    ("pwrite64", 181),
    ("readv", 145),
    ("writev", 146),
    ("access", 33),
    ("pipe", 42),
    ("select", 82),
    ("sched_yield", 158),
    ("mremap", 163),
    ("madvise", 219),
    ("dup", 41),
    ("dup2", 63),
    ("nanosleep", 162),
    ("getpid", 20),
    ("socketcall", 102),
    ("clone", 120),
    ("fork", 2),
    ("vfork", 190),
    ("execve", 11),
    ("exit", 1),
    ("wait4", 114),
    ("kill", 37),
    ("uname", 122),
    ("fcntl", 55),
    ("fsync", 118),
    ("getcwd", 183),
    ("chdir", 12),
    ("rename", 38),
    ("mkdir", 39),
    ("rmdir", 40),
    ("unlink", 10),
    ("readlink", 85),
    ("chmod", 15),
    ("getuid", 24),
    ("getgid", 47),
    ("getppid", 64),
    ("gettid", 224),
    ("futex", 240),
    ("clock_gettime", 265),
    ("exit_group", 252),
    ("openat", 295),
    ("newfstatat", 300),
    ("getrandom", 355),
    ("execveat", 358),
    ("statx", 383),
    ("rseq", 386),
    ("clone3", 435),
    ("close_range", 436),
    ("openat2", 437),
    ("faccessat2", 439),
];

fn table(arch: Architecture) -> &'static [(&'static str, u32)] {
    match arch {
        Architecture::X86_64 => X64,
        Architecture::Aarch64 => ARM,
        Architecture::X86 => X86,
    }
}
fn number(arch: Architecture, name: &str) -> Option<u32> {
    table(arch)
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, v)| *v)
}

pub fn parse_policy(input: &str) -> Result<Policy, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(format!("input exceeds {MAX_INPUT_BYTES} bytes"));
    }
    let parsed: InputPolicy =
        serde_json::from_str(input).map_err(|e| format!("invalid policy: {e}"))?;
    if parsed.observed.len() > MAX_SYSCALLS {
        return Err(format!("observed syscall count exceeds {MAX_SYSCALLS}"));
    }
    if parsed.rules.len() > MAX_RULES {
        return Err(format!("rule count exceeds {MAX_RULES}"));
    }
    for (index, rule) in parsed.rules.iter().enumerate() {
        if rule.args.len() > MAX_PREDICATES_PER_RULE {
            return Err(format!("rule {index} has too many predicates"));
        }
        if rule.args.iter().any(|p| match p {
            Predicate::Eq { arg, .. }
            | Predicate::Ne { arg, .. }
            | Predicate::MaskedEq { arg, .. } => *arg > 5,
        }) {
            return Err(format!("rule {index} argument index must be in 0..=5"));
        }
        if rule
            .args
            .iter()
            .any(|p| matches!(p, Predicate::MaskedEq { mask: 0, .. }))
        {
            return Err(format!("rule {index} has zero predicate mask"));
        }
    }
    if parsed
        .observed
        .iter()
        .any(|s| s.is_empty() || s.len() > 128)
        || parsed
            .rules
            .iter()
            .any(|r| r.syscall.is_empty() || r.syscall.len() > 128)
    {
        return Err("syscall names must contain 1..=128 bytes".into());
    }
    Ok(Policy {
        architecture: parsed.architecture,
        observed: parsed.observed,
        rules: parsed.rules,
    })
}

pub fn analyze(policy: &Policy) -> Report {
    let mut diagnostics = Vec::new();
    let mut observed: BTreeSet<String> = policy.observed.iter().cloned().collect();
    let mut rule_syscalls = BTreeSet::new();
    let mut reachable = BTreeSet::new();
    for (index, rule) in policy.rules.iter().enumerate() {
        rule_syscalls.insert(rule.syscall.clone());
        let actual = number(policy.architecture, &rule.syscall);
        if let Some(declared) = rule.number {
            if actual != Some(declared) {
                diagnostics.push(Diagnostic {
                    code: "architecture_number_mismatch".into(),
                    message: format!(
                        "declared syscall number {declared} does not match {:?} number {:?}",
                        policy.architecture, actual
                    ),
                    rule: Some(index),
                    syscall: Some(rule.syscall.clone()),
                });
            }
        }
        if !rule.args.is_empty() {
            diagnostics.push(Diagnostic { code:"argument_filter_review".into(), message:"argument predicates are evaluated as conjunctions for coverage; runtime filter precedence may differ".into(), rule:Some(index), syscall:Some(rule.syscall.clone()) });
        }
    }
    observed.extend(rule_syscalls);
    let mut decisions = Vec::new();
    for syscall in observed {
        let matching: Vec<(usize, &Rule)> = policy
            .rules
            .iter()
            .enumerate()
            .filter(|(_, r)| r.syscall == syscall)
            .collect();
        let mut covering = Vec::new();
        for (idx, rule) in &matching {
            if rule.args.is_empty() {
                covering.push(*idx);
            }
        }
        let action = if covering.is_empty() {
            "uncovered"
        } else if matching
            .iter()
            .any(|(_, r)| r.action == Action::Allow && r.args.is_empty())
        {
            "allow"
        } else {
            "deny"
        };
        if action == "uncovered" {
            diagnostics.push(Diagnostic { code:"uncovered_syscall".into(), message:"no unconditional rule covers this syscall; argument-filtered rules may cover only some inputs".into(), rule:None, syscall:Some(syscall.clone()) });
        }
        let all_indices: Vec<usize> = matching.iter().map(|(i, _)| *i).collect();
        for (idx, rule) in matching {
            if !reachable.contains(&idx) && covering.contains(&idx) {
                reachable.insert(idx);
            }
            if covering.contains(&idx) && covering.iter().any(|other| other < &idx) {
                diagnostics.push(Diagnostic { code:"shadowed_rule".into(), message:"rule follows an unconditional rule for the same syscall and is unreachable under first-match semantics".into(), rule:Some(idx), syscall:Some(syscall.clone()) });
            }
            let _ = rule;
        }
        decisions.push(SyscallDecision {
            syscall: syscall.clone(),
            action: action.into(),
            matched_rules: all_indices,
            reason: if covering.is_empty() {
                "no unconditional rule".into()
            } else {
                "unconditional rule applies".into()
            },
        });
    }
    for (index, rule) in policy.rules.iter().enumerate() {
        if !reachable.contains(&index) {
            diagnostics.push(Diagnostic {
                code: "unreachable_rule".into(),
                message: "rule cannot independently establish coverage".into(),
                rule: Some(index),
                syscall: Some(rule.syscall.clone()),
            });
        }
    }
    let observed_count = policy.observed.iter().collect::<BTreeSet<_>>().len();
    let covered_observed = policy
        .observed
        .iter()
        .collect::<BTreeSet<_>>()
        .iter()
        .filter(|name| {
            decisions
                .iter()
                .any(|d| &d.syscall == **name && d.action != "uncovered")
        })
        .count();
    let coverage_percent = if observed_count == 0 {
        100.0
    } else {
        covered_observed as f64 * 100.0 / observed_count as f64
    };
    Report {
        architecture: policy.architecture,
        decisions,
        diagnostics,
        observed_count,
        covered_count: covered_observed,
        coverage_percent,
        rule_count: policy.rules.len(),
        reachable_rule_count: reachable.len(),
    }
}

pub fn report_json(report: &Report) -> Result<String, String> {
    serde_json::to_string_pretty(report).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn architecture_numbers_and_coverage_are_checked() {
        let p = parse_policy(r#"{"architecture":"x86_64","observed":["read","write","unknown"],"rules":[{"syscall":"read","action":"allow","number":0},{"syscall":"write","action":"deny","number":4}]}"#).unwrap();
        let r = analyze(&p);
        assert_eq!(r.covered_count, 2);
        assert_eq!(r.coverage_percent, 200.0 / 3.0);
        assert!(r
            .diagnostics
            .iter()
            .any(|d| d.code == "architecture_number_mismatch"));
        assert!(r
            .diagnostics
            .iter()
            .any(|d| d.code == "uncovered_syscall" && d.syscall.as_deref() == Some("unknown")));
    }
    #[test]
    fn argument_rules_do_not_claim_full_coverage() {
        let p = parse_policy(r#"{"architecture":"aarch64","observed":["read"],"rules":[{"syscall":"read","action":"allow","args":[{"op":"eq","arg":0,"value":3}]}]}"#).unwrap();
        assert_eq!(analyze(&p).decisions[0].action, "uncovered");
    }
}
