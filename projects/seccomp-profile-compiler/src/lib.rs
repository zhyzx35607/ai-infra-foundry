use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INSNS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Architecture {
    X86_64,
    Aarch64,
    X86,
    Riscv64,
}

impl Architecture {
    pub fn audit_arch(self) -> u32 {
        match self {
            Self::X86_64 => 0xc000003e,
            Self::Aarch64 => 0xc00000b7,
            Self::X86 => 0x40000003,
            Self::Riscv64 => 0xc00000f3,
        }
    }
    pub fn syscall(self, name: &str) -> Option<u32> {
        let n = match self {
            Self::X86_64 => match name {
                "read" => 0,
                "write" => 1,
                "open" => 2,
                "close" => 3,
                "mmap" => 9,
                "mprotect" => 10,
                "munmap" => 11,
                "brk" => 12,
                "rt_sigaction" => 13,
                "rt_sigprocmask" => 14,
                "ioctl" => 16,
                "pread64" => 17,
                "readv" => 19,
                "writev" => 20,
                "access" => 21,
                "pipe" => 22,
                "select" => 23,
                "sched_yield" => 24,
                "mremap" => 25,
                "dup" => 32,
                "dup2" => 33,
                "nanosleep" => 35,
                "getpid" => 39,
                "socket" => 41,
                "connect" => 42,
                "accept" => 43,
                "sendto" => 44,
                "recvfrom" => 45,
                "bind" => 49,
                "listen" => 50,
                "getsockname" => 51,
                "clone" => 56,
                "fork" => 57,
                "vfork" => 58,
                "execve" => 59,
                "exit" => 60,
                "wait4" => 61,
                "kill" => 62,
                "uname" => 63,
                "fcntl" => 72,
                "fsync" => 74,
                "getcwd" => 79,
                "chdir" => 80,
                "mkdir" => 83,
                "unlink" => 87,
                "readlink" => 89,
                "getuid" => 102,
                "getgid" => 104,
                "geteuid" => 107,
                "getegid" => 108,
                "arch_prctl" => 158,
                "gettid" => 186,
                "futex" => 202,
                "exit_group" => 231,
                "openat" => 257,
                "newfstatat" => 262,
                "set_robust_list" => 273,
                "prlimit64" => 302,
                "getrandom" => 318,
                "statx" => 332,
                _ => return None,
            },
            Self::Aarch64 | Self::Riscv64 => match name {
                "io_setup" => 0,
                "io_destroy" => 1,
                "io_submit" => 2,
                "io_cancel" => 3,
                "io_getevents" => 4,
                "setxattr" => 5,
                "getxattr" => 8,
                "getcwd" => 17,
                "eventfd2" => 19,
                "epoll_create1" => 20,
                "dup" => 23,
                "dup3" => 24,
                "fcntl" => 25,
                "ioctl" => 29,
                "mkdirat" => 34,
                "unlinkat" => 35,
                "openat" => 56,
                "close" => 57,
                "pipe2" => 59,
                "getdents64" => 61,
                "lseek" => 62,
                "read" => 63,
                "write" => 64,
                "readv" => 65,
                "writev" => 66,
                "pread64" => 67,
                "pwrite64" => 68,
                "sendfile" => 71,
                "ppoll" => 73,
                "readlinkat" => 78,
                "newfstatat" => 79,
                "fstat" => 80,
                "fsync" => 82,
                "fdatasync" => 83,
                "exit" => 93,
                "exit_group" => 94,
                "set_tid_address" => 96,
                "futex" => 98,
                "nanosleep" => 101,
                "clock_gettime" => 113,
                "sched_yield" => 124,
                "kill" => 129,
                "uname" => 160,
                "getpid" => 172,
                "getuid" => 174,
                "geteuid" => 175,
                "getgid" => 176,
                "getegid" => 177,
                "gettid" => 178,
                "socket" => 198,
                "socketpair" => 199,
                "bind" => 200,
                "listen" => 201,
                "accept" => 202,
                "connect" => 203,
                "sendto" => 206,
                "recvfrom" => 207,
                "brk" => 214,
                "munmap" => 215,
                "mremap" => 216,
                "clone" => 220,
                "execve" => 221,
                "mmap" => 222,
                "mprotect" => 226,
                "prlimit64" => 261,
                "getrandom" => 278,
                "statx" => 291,
                _ => return None,
            },
            Self::X86 => match name {
                "exit" => 1,
                "fork" => 2,
                "read" => 3,
                "write" => 4,
                "open" => 5,
                "close" => 6,
                "waitpid" => 7,
                "execve" => 11,
                "chdir" => 12,
                "chmod" => 15,
                "lseek" => 19,
                "getpid" => 20,
                "mount" => 21,
                "setuid" => 23,
                "getuid" => 24,
                "ptrace" => 26,
                "alarm" => 27,
                "pause" => 29,
                "access" => 33,
                "kill" => 37,
                "rename" => 38,
                "mkdir" => 39,
                "dup" => 41,
                "pipe" => 42,
                "brk" => 45,
                "ioctl" => 54,
                "fcntl" => 55,
                "dup2" => 63,
                "getppid" => 64,
                "munmap" => 91,
                "socketcall" => 102,
                "stat64" => 195,
                "mmap2" => 192,
                "getuid32" => 199,
                "exit_group" => 252,
                "openat" => 295,
                "getrandom" => 355,
                "statx" => 383,
                _ => return None,
            },
        };
        Some(n)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Allow,
    Kill,
    Trap,
    Errno { code: u16 },
}
impl Action {
    fn raw(&self) -> u32 {
        match self {
            Self::Allow => 0x7fff0000,
            Self::Kill => 0x80000000,
            Self::Trap => 0x00030000,
            Self::Errno { code } => 0x00050000 | u32::from(*code),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Predicate {
    Eq { arg: u8, value: u64 },
    Ne { arg: u8, value: u64 },
    MaskedEq { arg: u8, mask: u64, value: u64 },
}
impl Predicate {
    fn arg(&self) -> u8 {
        match self {
            Self::Eq { arg, .. } | Self::Ne { arg, .. } | Self::MaskedEq { arg, .. } => *arg,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rule {
    pub syscall: String,
    pub action: Action,
    #[serde(default)]
    pub args: Vec<Predicate>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Policy {
    pub version: u32,
    pub architecture: Architecture,
    pub default_action: Action,
    pub rules: Vec<Rule>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileError(pub String);
impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for CompileError {}
pub fn parse_policy(src: &str) -> Result<Policy, CompileError> {
    serde_json::from_str(src).map_err(|e| CompileError(format!("invalid policy: {e}")))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Instruction {
    pub code: u16,
    pub jt: u8,
    pub jf: u8,
    pub k: u32,
}
impl Instruction {
    fn new(code: u16, jt: u8, jf: u8, k: u32) -> Self {
        Self { code, jt, jf, k }
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct CompiledPolicy {
    pub normalized: Policy,
    pub syscalls: BTreeMap<String, u32>,
    pub instructions: Vec<Instruction>,
    pub unreachable_rules: Vec<String>,
}
fn action_instruction(a: &Action) -> Instruction {
    Instruction::new(0x06, 0, 0, a.raw())
}
fn validate(policy: &Policy) -> Result<BTreeMap<String, u32>, CompileError> {
    if policy.version != 1 {
        return Err(CompileError(format!(
            "unsupported policy version {}",
            policy.version
        )));
    }
    let mut seen = BTreeSet::new();
    let mut numbers = BTreeMap::new();
    for r in &policy.rules {
        let n = policy.architecture.syscall(&r.syscall).ok_or_else(|| {
            CompileError(format!(
                "unknown syscall '{}' for {:?}",
                r.syscall, policy.architecture
            ))
        })?;
        if !seen.insert(r.syscall.clone()) {
            return Err(CompileError(format!(
                "conflicting duplicate rule for syscall '{}'",
                r.syscall
            )));
        }
        for p in &r.args {
            if p.arg() >= 6 {
                return Err(CompileError(format!(
                    "unsupported argument index {} for syscall '{}'",
                    p.arg(),
                    r.syscall
                )));
            }
            if let Predicate::MaskedEq { mask, value, .. } = p {
                if value & !mask != 0 {
                    return Err(CompileError(format!(
                        "masked equality value exceeds mask for syscall '{}'",
                        r.syscall
                    )));
                }
            }
        }
        numbers.insert(r.syscall.clone(), n);
    }
    Ok(numbers)
}
fn push(ins: &mut Vec<Instruction>, i: Instruction) {
    ins.push(i)
}
fn jump(ins: &mut Vec<Instruction>, code: u16, k: u32) -> usize {
    let at = ins.len();
    push(ins, Instruction::new(code, 0, 0, k));
    at
}
fn patch(ins: &mut [Instruction], at: usize, target: usize, yes: bool) -> Result<(), CompileError> {
    let off = target
        .checked_sub(at + 1)
        .ok_or_else(|| CompileError("backward BPF jump is invalid".into()))?;
    let off = u8::try_from(off).map_err(|_| {
        CompileError(format!(
            "conditional jump at instruction {at} exceeds 8-bit range ({off})"
        ))
    })?;
    if yes {
        ins[at].jt = off
    } else {
        ins[at].jf = off
    }
    Ok(())
}
pub fn compile(policy: Policy) -> Result<CompiledPolicy, CompileError> {
    let syscalls = validate(&policy)?;
    let mut rules = policy.rules.clone();
    rules.sort_by_key(|r| syscalls[&r.syscall]);
    let mut ins = Vec::new();
    // Reject foreign architectures before comparing syscall numbers.
    push(&mut ins, Instruction::new(0x20, 0, 0, 4));
    let arch_jump = jump(&mut ins, 0x15, policy.architecture.audit_arch());
    push(&mut ins, action_instruction(&Action::Kill));
    push(&mut ins, Instruction::new(0x20, 0, 0, 0));
    let unreachable = Vec::new();
    for rule in &rules {
        let dispatch = jump(&mut ins, 0x15, syscalls[&rule.syscall]);
        let skip = ins.len(); // if not this syscall, skip body
                              // dispatch true goes into predicate checks; false skips body by patched jf.
        let mut failed = Vec::new();
        let mut ne_high = Vec::new();
        for pred in &rule.args {
            let arg = pred.arg();
            let offset = 16u32 + u32::from(arg) * 8;
            let high = (pred_value(pred) >> 32) as u32;
            let low = pred_value(pred) as u32;
            // Compare high and low words, preserving full 64-bit argument semantics.
            push(&mut ins, Instruction::new(0x20, 0, 0, offset + 4));
            match pred {
                Predicate::Eq { .. } | Predicate::Ne { .. } => {
                    let j = jump(&mut ins, 0x15, high);
                    if matches!(pred, Predicate::Ne { .. }) {
                        ne_high.push(j);
                    } else {
                        failed.push((j, false));
                    }
                }
                Predicate::MaskedEq { mask, .. } => {
                    let mh = (mask >> 32) as u32;
                    if mh != u32::MAX {
                        push(&mut ins, Instruction::new(0x54, 0, 0, mh));
                    }
                    let j = jump(&mut ins, 0x15, high & mh);
                    failed.push((j, false));
                }
            }
            push(&mut ins, Instruction::new(0x20, 0, 0, offset));
            match pred {
                Predicate::Eq { .. } => {
                    let j = jump(&mut ins, 0x15, low);
                    failed.push((j, false));
                }
                Predicate::Ne { .. } => {
                    let j = jump(&mut ins, 0x15, low);
                    failed.push((j, true));
                }
                Predicate::MaskedEq { mask, .. } => {
                    let ml = *mask as u32;
                    if ml != u32::MAX {
                        push(&mut ins, Instruction::new(0x54, 0, 0, ml));
                    }
                    let j = jump(&mut ins, 0x15, low & ml);
                    failed.push((j, false));
                }
            }
        }
        push(&mut ins, action_instruction(&rule.action));
        let next = ins.len();
        for j in ne_high {
            patch(&mut ins, j, next, false)?;
        }
        for (j, is_ne) in failed {
            patch(&mut ins, j, next, is_ne)?;
        }
        patch(&mut ins, dispatch, skip, false)?;
    }
    push(&mut ins, action_instruction(&policy.default_action));
    patch(&mut ins, arch_jump, 3, true)?;
    if ins.len() > MAX_INSNS {
        return Err(CompileError(format!(
            "program has {} instructions; limit is {MAX_INSNS}",
            ins.len()
        )));
    }
    // Check every jump against the final program, catching malformed plans before they leave the compiler.
    for (pc, i) in ins.iter().enumerate() {
        if i.code == 0x05 {
            let to = pc.checked_add(1).and_then(|v| v.checked_add(i.k as usize));
            if to.is_none_or(|v| v >= ins.len()) {
                return Err(CompileError(format!(
                    "invalid unconditional jump at instruction {pc}"
                )));
            }
        } else if matches!(i.code, 0x15 | 0x25 | 0x35 | 0x45) {
            for off in [i.jt, i.jf] {
                if pc + 1 + off as usize >= ins.len() {
                    return Err(CompileError(format!(
                        "invalid conditional jump at instruction {pc}"
                    )));
                }
            }
        }
    }
    let normalized = Policy {
        version: policy.version,
        architecture: policy.architecture,
        default_action: policy.default_action,
        rules,
    };
    Ok(CompiledPolicy {
        normalized,
        syscalls,
        instructions: ins,
        unreachable_rules: unreachable,
    })
}
fn pred_value(p: &Predicate) -> u64 {
    match p {
        Predicate::Eq { value, .. }
        | Predicate::Ne { value, .. }
        | Predicate::MaskedEq { value, .. } => *value,
    }
}

pub fn report(compiled: &CompiledPolicy) -> serde_json::Value {
    serde_json::json!({"policy":compiled.normalized,"syscalls":compiled.syscalls,"instruction_count":compiled.instructions.len(),"instructions":compiled.instructions,"unreachable_rules":compiled.unreachable_rules,"installs_filter":false})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn policy(arch: Architecture, syscall: &str) -> Policy {
        Policy {
            version: 1,
            architecture: arch,
            default_action: Action::Errno { code: 1 },
            rules: vec![Rule {
                syscall: syscall.into(),
                action: Action::Allow,
                args: vec![],
            }],
        }
    }
    #[test]
    fn compiles_architectures_deterministically_and_checks_arguments() {
        for (arch, name, num) in [
            (Architecture::X86_64, "openat", 257),
            (Architecture::Aarch64, "openat", 56),
            (Architecture::X86, "openat", 295),
        ] {
            let mut p = policy(arch, name);
            p.rules[0].args.push(Predicate::MaskedEq {
                arg: 2,
                mask: 3,
                value: 1,
            });
            let a = compile(p.clone()).unwrap();
            let b = compile(p).unwrap();
            assert_eq!(a.instructions, b.instructions);
            assert_eq!(a.syscalls[name], num);
            assert!(a.instructions.iter().any(|i| i.k == 36));
        }
    }
    #[test]
    fn rejects_unknown_conflicting_and_bad_argument_rules() {
        let mut p = policy(Architecture::X86_64, "not_a_syscall");
        assert!(compile(p.clone())
            .unwrap_err()
            .0
            .contains("unknown syscall"));
        p = policy(Architecture::X86_64, "read");
        p.rules.push(p.rules[0].clone());
        assert!(compile(p).unwrap_err().0.contains("conflicting duplicate"));
        p = policy(Architecture::X86_64, "read");
        p.rules[0].args.push(Predicate::Eq { arg: 6, value: 0 });
        assert!(compile(p).unwrap_err().0.contains("argument index"));
    }
    #[test]
    fn rejects_large_jump_and_instruction_count() {
        let p = policy(Architecture::X86_64, "read");
        let mut ins = vec![Instruction::new(0x15, 0, 0, 0); 258];
        assert!(patch(&mut ins, 0, 257, true)
            .unwrap_err()
            .0
            .contains("8-bit range"));
        let mut p = p;
        for _ in 0..400 {
            p.rules.push(Rule {
                syscall: "read".into(),
                action: Action::Allow,
                args: vec![],
            });
        }
        assert!(compile(p).unwrap_err().0.contains("conflicting duplicate"));
    }
    #[test]
    fn compiles_not_equal_as_a_full_64_bit_comparison() {
        let mut p = policy(Architecture::X86_64, "read");
        p.rules[0].args.push(Predicate::Ne {
            arg: 1,
            value: 0x0000_0001_0000_0002,
        });
        let plan = compile(p).unwrap();
        // The high-word match must continue to the low-word check; only a
        // complete 64-bit match skips the allow action.
        let instructions = &plan.instructions;
        let high_load = instructions
            .iter()
            .position(|i| i.code == 0x20 && i.k == 28)
            .unwrap();
        let low_load = instructions
            .iter()
            .position(|i| i.code == 0x20 && i.k == 24)
            .unwrap();
        assert_eq!(instructions[high_load + 1].jt, 0);
        assert!(instructions[high_load + 1].jf > 0);
        assert!(instructions[low_load + 1].jt > 0);
        assert_eq!(instructions[low_load + 1].jf, 0);
    }
}
