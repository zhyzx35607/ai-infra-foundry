use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub const MAX_RULES: usize = 256;
pub const MAX_INSTRUCTIONS: usize = 4096;
pub const MAX_POLICY_BYTES: usize = 1024 * 1024;
pub const MAX_PREDICATES_PER_RULE: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Allow,
    Errno,
    Kill,
    Log,
    Trace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Predicate {
    Eq { arg: u8, value: u32 },
    Ne { arg: u8, value: u32 },
    Ge { arg: u8, value: u32 },
    Le { arg: u8, value: u32 },
    MaskedEq { arg: u8, mask: u32, value: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub syscall: String,
    pub action: Action,
    #[serde(default)]
    pub args: Vec<Predicate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub architecture: String,
    pub default_action: Action,
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub severity: String,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Coverage {
    pub action: Action,
    pub syscalls: Vec<String>,
    pub cases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Instruction {
    pub index: usize,
    pub code: u16,
    pub op: String,
    pub jt: u8,
    pub jf: u8,
    pub k: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Compilation {
    pub architecture: String,
    pub instructions: Vec<Instruction>,
    pub diagnostics: Vec<Diagnostic>,
    pub coverage: Vec<Coverage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileError(pub String);
impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for CompileError {}

pub fn parse_policy(input: &str) -> Result<Policy, CompileError> {
    if input.len() > MAX_POLICY_BYTES {
        return Err(CompileError(format!(
            "policy exceeds byte limit ({MAX_POLICY_BYTES})"
        )));
    }
    let p: Policy = serde_json::from_str(input)
        .map_err(|e| CompileError(format!("invalid policy JSON: {e}")))?;
    validate_policy(&p)?;
    Ok(p)
}

fn validate_policy(p: &Policy) -> Result<(), CompileError> {
    if !matches!(p.architecture.as_str(), "x86_64" | "aarch64") {
        return Err(CompileError(format!(
            "unsupported architecture {:?}",
            p.architecture
        )));
    }
    if p.rules.len() > MAX_RULES {
        return Err(CompileError(format!("rule limit exceeded ({MAX_RULES})")));
    }
    for r in &p.rules {
        if r.args.len() > MAX_PREDICATES_PER_RULE {
            return Err(CompileError(format!(
                "predicate limit exceeded ({MAX_PREDICATES_PER_RULE}) for {}",
                r.syscall
            )));
        }
        if syscall_number(&p.architecture, &r.syscall).is_none() {
            return Err(CompileError(format!(
                "unknown syscall {:?} for {}",
                r.syscall, p.architecture
            )));
        }
        for pred in &r.args {
            let (arg, invalid_mask) = match pred {
                Predicate::Eq { arg, .. }
                | Predicate::Ne { arg, .. }
                | Predicate::Ge { arg, .. }
                | Predicate::Le { arg, .. } => (*arg, false),
                Predicate::MaskedEq { arg, mask, value } => (*arg, value & !mask != 0),
            };
            if arg >= 6 {
                return Err(CompileError(format!(
                    "argument index {arg} is outside 0..6"
                )));
            }
            if invalid_mask {
                return Err(CompileError(
                    "masked_eq value contains bits outside mask".into(),
                ));
            }
        }
    }
    Ok(())
}

pub fn compile(p: &Policy) -> Result<Compilation, CompileError> {
    validate_policy(p)?;
    let arch = if p.architecture == "x86_64" {
        0xc000003e
    } else {
        0xc00000b7
    };
    let mut code = vec![
        ins("load_arch", 0, 0, 4),
        ins("jeq", 1, 0, arch),
        ret(Action::Kill),
        ins("load_nr", 0, 0, 0),
    ];
    let mut diagnostics = Vec::new();
    let mut seen: BTreeMap<u32, Vec<Vec<Predicate>>> = BTreeMap::new();
    let mut coverage: BTreeMap<Action, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    let mut dispatch_patches = Vec::new();
    let mut rule_blocks = Vec::new();
    for rule in &p.rules {
        let nr = syscall_number(&p.architecture, &rule.syscall).unwrap();
        let prior_conditions = seen.entry(nr).or_default();
        if prior_conditions.iter().any(|prior| prior == &rule.args) {
            diagnostics.push(Diagnostic {
                severity: "warning".into(),
                code: if rule.args.is_empty() {
                    "unreachable_rule"
                } else {
                    "shadowed_condition"
                }
                .into(),
                message: format!(
                    "{} repeats an earlier identical argument condition",
                    rule.syscall
                ),
            });
            continue;
        }
        if !prior_conditions.is_empty() {
            diagnostics.push(Diagnostic {
                severity: "warning".into(),
                code: "unreachable_rule".into(),
                message: format!(
                    "{} is unreachable because an earlier rule already handles the syscall",
                    rule.syscall
                ),
            });
            continue;
        }
        prior_conditions.push(rule.args.clone());
        let case = if rule.args.is_empty() {
            rule.syscall.clone()
        } else {
            format!("{} when {}", rule.syscall, describe_predicates(&rule.args))
        };
        let (syscalls, cases) = coverage.entry(rule.action).or_default();
        if rule.args.is_empty() {
            syscalls.insert(rule.syscall.clone());
        }
        cases.insert(case);
        code.push(ins("jeq", 0, 1, nr));
        let patch_index = code.len();
        code.push(ins("ja", 0, 0, 0));
        dispatch_patches.push((patch_index, rule_blocks.len()));
        rule_blocks.push(rule.clone());
    }
    code.push(ret(p.default_action));
    let mut block_starts = Vec::new();
    let mut fallback_patches = Vec::new();
    for rule in &rule_blocks {
        block_starts.push(code.len());
        let predicate_start = code.len();
        for predicate in &rule.args {
            emit_predicate(&mut code, predicate);
        }
        code.push(ret(rule.action));
        let fallback_target = code.len();
        code.push(ret(p.default_action));
        fallback_patches.extend(
            (predicate_start..fallback_target)
                .filter(|index| code[*index].code == 0x05)
                .map(|index| (index, fallback_target)),
        );
    }
    for (instruction, block) in dispatch_patches {
        code[instruction].k = jump_offset(instruction, block_starts[block])?;
    }
    for (instruction, target) in fallback_patches {
        code[instruction].k = jump_offset(instruction, target)?;
    }
    if code.len() > MAX_INSTRUCTIONS {
        return Err(CompileError(format!(
            "instruction limit exceeded ({MAX_INSTRUCTIONS})"
        )));
    }
    validate_jumps(&code)?;
    let mut cov = Vec::new();
    for action in [
        Action::Allow,
        Action::Errno,
        Action::Kill,
        Action::Log,
        Action::Trace,
    ] {
        let (syscalls, cases) = coverage.remove(&action).unwrap_or_default();
        if !cases.is_empty() {
            cov.push(Coverage {
                action,
                syscalls: syscalls.into_iter().collect(),
                cases: cases.into_iter().collect(),
            });
        }
    }
    cov.push(Coverage {
        action: p.default_action,
        syscalls: vec!["* (unmatched syscalls)".into()],
        cases: vec!["unmatched syscalls and argument cases".into()],
    });
    Ok(Compilation {
        architecture: p.architecture.clone(),
        instructions: code
            .iter()
            .enumerate()
            .map(|(i, x)| Instruction {
                index: i,
                ..x.clone()
            })
            .collect(),
        diagnostics,
        coverage: cov,
    })
}

fn describe_predicates(predicates: &[Predicate]) -> String {
    predicates
        .iter()
        .map(|predicate| match predicate {
            Predicate::Eq { arg, value } => format!("arg{arg} == {value}"),
            Predicate::Ne { arg, value } => format!("arg{arg} != {value}"),
            Predicate::Ge { arg, value } => format!("arg{arg} >= {value}"),
            Predicate::Le { arg, value } => format!("arg{arg} <= {value}"),
            Predicate::MaskedEq { arg, mask, value } => {
                format!("arg{arg} & {mask:#x} == {value:#x}")
            }
        })
        .collect::<Vec<_>>()
        .join(" and ")
}

fn emit_predicate(code: &mut Vec<Instruction>, p: &Predicate) {
    let arg_offset = |arg: u8| 16 + u32::from(arg) * 8;
    match p {
        Predicate::Eq { arg, value } => {
            code.push(ins("load_arg", 0, 0, arg_offset(*arg)));
            code.push(ins("jeq", 1, 0, *value));
        }
        Predicate::Ne { arg, value } => {
            code.push(ins("load_arg", 0, 0, arg_offset(*arg)));
            code.push(ins("jeq", 0, 1, *value));
        }
        Predicate::Ge { arg, value } => {
            code.push(ins("load_arg", 0, 0, arg_offset(*arg)));
            code.push(ins("jge", 1, 0, *value));
        }
        Predicate::Le { arg, value } => {
            code.push(ins("load_arg", 0, 0, arg_offset(*arg)));
            code.push(ins("jgt", 0, 1, *value));
        }
        Predicate::MaskedEq { arg, mask, value } => {
            code.push(ins("load_arg", 0, 0, arg_offset(*arg)));
            code.push(ins("and", 0, 0, *mask));
            code.push(ins("jeq", 1, 0, *value));
        }
    }
    code.push(ins("ja", 0, 0, 0));
}
fn ins(op: &str, jt: u8, jf: u8, k: u32) -> Instruction {
    Instruction {
        index: 0,
        code: match op {
            "load_arch" | "load_nr" | "load_arg" => 0x20,
            "jeq" => 0x15,
            "jgt" => 0x25,
            "jge" => 0x35,
            "and" => 0x54,
            "ja" => 0x05,
            _ => 0,
        },
        op: op.into(),
        jt,
        jf,
        k,
    }
}
fn ret(a: Action) -> Instruction {
    let mut instruction = ins(
        match a {
            Action::Allow => "ret_allow",
            Action::Errno => "ret_errno",
            Action::Kill => "ret_kill",
            Action::Log => "ret_log",
            Action::Trace => "ret_trace",
        },
        0,
        0,
        0,
    );
    instruction.code = 0x06;
    instruction.k = match a {
        Action::Kill => 0x80000000,
        Action::Allow => 0x7fff0000,
        Action::Errno => 0x00050000 | 1,
        Action::Log => 0x7ffc0000,
        Action::Trace => 0x7ff00000,
    };
    instruction
}
fn jump_offset(from: usize, to: usize) -> Result<u32, CompileError> {
    let offset = to
        .checked_sub(from + 1)
        .ok_or_else(|| CompileError("backward jumps are not supported".into()))?;
    u32::try_from(offset).map_err(|_| CompileError("jump target exceeds classic BPF range".into()))
}
fn validate_jumps(c: &[Instruction]) -> Result<(), CompileError> {
    for (i, x) in c.iter().enumerate() {
        if x.code == 0x05 {
            if i + 1 + x.k as usize >= c.len() {
                return Err(CompileError(format!("jump at {i} targets outside program")));
            }
        } else if matches!(x.code, 0x15 | 0x25 | 0x35) {
            for d in [x.jt, x.jf] {
                if i + 1 + d as usize >= c.len() {
                    return Err(CompileError(format!(
                        "conditional jump at {i} targets outside program"
                    )));
                }
            }
        }
    }
    Ok(())
}

pub fn syscall_number(arch: &str, name: &str) -> Option<u32> {
    let table: &[(&str, u32)] = match arch {
        "x86_64" => &[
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
            ("writev", 20),
            ("access", 21),
            ("pipe", 22),
            ("select", 23),
            ("sched_yield", 24),
            ("dup", 32),
            ("dup2", 33),
            ("nanosleep", 35),
            ("getpid", 39),
            ("socket", 41),
            ("connect", 42),
            ("accept", 43),
            ("sendto", 44),
            ("recvfrom", 45),
            ("fork", 57),
            ("execve", 59),
            ("exit", 60),
            ("wait4", 61),
            ("kill", 62),
            ("fcntl", 72),
            ("fsync", 74),
            ("getcwd", 79),
            ("chdir", 80),
            ("getuid", 102),
            ("ptrace", 101),
            ("getgid", 104),
            ("geteuid", 107),
            ("getegid", 108),
            ("getppid", 110),
            ("gettid", 186),
            ("futex", 202),
            ("exit_group", 231),
            ("openat", 257),
            ("newfstatat", 262),
            ("set_robust_list", 273),
            ("prlimit64", 302),
            ("getrandom", 318),
            ("execveat", 322),
            ("statx", 332),
        ],
        "aarch64" => &[
            ("ioctl", 29),
            ("mmap", 222),
            ("munmap", 215),
            ("mprotect", 226),
            ("brk", 214),
            ("pread64", 67),
            ("read", 63),
            ("write", 64),
            ("writev", 66),
            ("close", 57),
            ("exit", 93),
            ("exit_group", 94),
            ("futex", 98),
            ("getpid", 172),
            ("gettid", 178),
            ("openat", 56),
            ("newfstatat", 79),
            ("rt_sigaction", 134),
            ("rt_sigprocmask", 135),
            ("getrandom", 278),
            ("execve", 221),
            ("execveat", 281),
            ("socket", 198),
            ("connect", 203),
            ("accept", 202),
            ("sendto", 206),
            ("recvfrom", 207),
            ("clone", 220),
            ("clone3", 435),
            ("statx", 291),
        ],
        _ => return None,
    };
    table.iter().find_map(|(n, v)| (*n == name).then_some(*v))
}

pub fn compile_json(input: &str) -> Result<String, CompileError> {
    let p = parse_policy(input)?;
    let c = compile(&p)?;
    serde_json::to_string_pretty(&c).map_err(|e| CompileError(e.to_string()))
}
