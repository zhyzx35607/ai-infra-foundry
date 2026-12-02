pub mod minimizer;

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_EVENTS: usize = 100_000;
pub const MAX_PROGRAM_INSNS: usize = 4096;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Architecture {
    X86_64,
    Aarch64,
}

impl Architecture {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "x86_64" | "amd64" => Some(Self::X86_64),
            "aarch64" | "arm64" => Some(Self::Aarch64),
            _ => None,
        }
    }
    pub fn syscall_number(self, name: &str) -> Option<u32> {
        let table: &[(&str, u32)] = match self {
            Self::X86_64 => &[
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
                ("readv", 19),
                ("writev", 20),
                ("access", 21),
                ("pipe", 22),
                ("select", 23),
                ("sched_yield", 24),
                ("mremap", 25),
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
                ("setsockopt", 54),
                ("getsockopt", 55),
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
                ("truncate", 76),
                ("ftruncate", 77),
                ("getcwd", 79),
                ("chdir", 80),
                ("rename", 82),
                ("mkdir", 83),
                ("rmdir", 84),
                ("unlink", 87),
                ("readlink", 89),
                ("chmod", 90),
                ("fchmod", 91),
                ("getuid", 102),
                ("getgid", 104),
                ("geteuid", 107),
                ("getegid", 108),
                ("getppid", 110),
                ("arch_prctl", 158),
                ("gettid", 186),
                ("futex", 202),
                ("set_tid_address", 218),
                ("clock_gettime", 228),
                ("exit_group", 231),
                ("openat", 257),
                ("newfstatat", 262),
                ("readlinkat", 267),
                ("set_robust_list", 273),
                ("prlimit64", 302),
                ("getrandom", 318),
                ("memfd_create", 319),
                ("execveat", 322),
                ("statx", 332),
            ],
            Self::Aarch64 => &[
                ("io_setup", 0),
                ("io_destroy", 1),
                ("io_submit", 2),
                ("io_cancel", 3),
                ("io_getevents", 4),
                ("setxattr", 5),
                ("lsetxattr", 6),
                ("fsetxattr", 7),
                ("getxattr", 8),
                ("lgetxattr", 9),
                ("fgetxattr", 10),
                ("listxattr", 11),
                ("llistxattr", 12),
                ("flistxattr", 13),
                ("removexattr", 14),
                ("lremovexattr", 15),
                ("fremovexattr", 16),
                ("getcwd", 17),
                ("eventfd2", 19),
                ("epoll_create1", 20),
                ("epoll_ctl", 21),
                ("epoll_pwait", 22),
                ("dup", 23),
                ("dup3", 24),
                ("fcntl", 25),
                ("ioctl", 29),
                ("mkdirat", 34),
                ("unlinkat", 35),
                ("symlinkat", 36),
                ("linkat", 37),
                ("renameat", 38),
                ("umount2", 39),
                ("mount", 40),
                ("fstat", 80),
                ("ftruncate", 46),
                ("openat", 56),
                ("close", 57),
                ("pipe2", 59),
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
                ("vmsplice", 75),
                ("splice", 76),
                ("tee", 77),
                ("readlinkat", 78),
                ("fstatat", 79),
                ("fstatfs", 44),
                ("fsync", 82),
                ("fdatasync", 83),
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
                ("getppid", 173),
                ("getuid", 174),
                ("geteuid", 175),
                ("getgid", 176),
                ("getegid", 177),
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
                ("setsockopt", 208),
                ("getsockopt", 209),
                ("shutdown", 210),
                ("sendmsg", 211),
                ("recvmsg", 212),
                ("brk", 214),
                ("munmap", 215),
                ("clone", 220),
                ("execve", 221),
                ("mmap", 222),
                ("mprotect", 226),
                ("prlimit64", 261),
                ("getrandom", 278),
                ("memfd_create", 279),
                ("execveat", 281),
                ("statx", 291),
            ],
        };
        table.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TraceEvent {
    pub arch: String,
    pub syscall: String,
    #[serde(default)]
    pub args: Vec<u64>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub message: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ArgEvidence {
    pub index: usize,
    pub distinct_values: usize,
    pub values: Vec<u64>,
    pub predicate: Option<String>,
    pub explanation: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CallProfile {
    pub arch: Architecture,
    pub syscall: String,
    pub number: u32,
    pub count: u64,
    pub arguments: Vec<ArgEvidence>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Profile {
    pub events: usize,
    pub calls: Vec<CallProfile>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Default)]
struct CallAggregate {
    number: u32,
    count: u64,
    arguments: Vec<BTreeMap<u64, u64>>,
}

pub fn parse_trace(
    input: &str,
    max_bytes: usize,
    max_events: usize,
) -> Result<(Vec<TraceEvent>, Vec<Diagnostic>), String> {
    if input.len() > max_bytes {
        return Err(format!("input exceeds configured byte limit ({max_bytes})"));
    }
    let mut events = Vec::new();
    let mut diagnostics = Vec::new();
    for (i, line) in input.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if events.len() >= max_events {
            return Err(format!(
                "event count exceeds configured limit ({max_events})"
            ));
        }
        match serde_json::from_str::<TraceEvent>(line) {
            Ok(e) => events.push(e),
            Err(e) => diagnostics.push(Diagnostic {
                line: i + 1,
                message: e.to_string(),
            }),
        }
    }
    Ok((events, diagnostics))
}

pub fn profile(events: &[TraceEvent], mut diagnostics: Vec<Diagnostic>) -> Profile {
    let mut calls: BTreeMap<(Architecture, String), CallAggregate> = BTreeMap::new();
    for (i, e) in events.iter().enumerate() {
        let Some(arch) = Architecture::parse(&e.arch) else {
            diagnostics.push(Diagnostic {
                line: i + 1,
                message: format!("unsupported architecture {}", e.arch),
            });
            continue;
        };
        let Some(number) = arch.syscall_number(&e.syscall) else {
            diagnostics.push(Diagnostic {
                line: i + 1,
                message: format!("unknown syscall {} for {}", e.syscall, e.arch),
            });
            continue;
        };
        let entry = calls
            .entry((arch, e.syscall.clone()))
            .or_insert_with(|| CallAggregate {
                number,
                ..CallAggregate::default()
            });
        entry.count += 1;
        if entry.arguments.len() < e.args.len() {
            entry.arguments.resize_with(e.args.len(), BTreeMap::new);
        }
        for (idx, value) in e.args.iter().enumerate() {
            *entry.arguments[idx].entry(*value).or_insert(0) += 1;
        }
    }
    let result = calls.into_iter().map(|((arch,syscall),aggregate)| CallProfile {
        arch, syscall, number: aggregate.number, count: aggregate.count,
        arguments: aggregate.arguments.into_iter().enumerate().map(|(index, values)| {
            let mut vals: Vec<u64> = values.keys().copied().collect(); vals.sort_unstable();
            let restrictive = (values.len()==1 && aggregate.count >= 20).then(|| format!("arg{index} == {}", vals[0]));
            let explanation = if values.len()==1 && aggregate.count<20 { "single observed value, but fewer than 20 observations; predicate withheld".into() } else if values.len()>1 { "multiple observed values; exact predicate would reject trace-backed behavior".into() } else { "stable value observed at least 20 times".into() };
            ArgEvidence{index,distinct_values:values.len(),values:vals,predicate:restrictive,explanation}
        }).collect()
    }).collect();
    Profile {
        events: events.len(),
        calls: result,
        diagnostics,
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Instruction {
    pub code: u16,
    pub jt: u8,
    pub jf: u8,
    pub k: u32,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CompiledPolicy {
    pub arch: Architecture,
    pub default_action: String,
    pub instructions: Vec<Instruction>,
    pub explanations: Vec<String>,
}
fn stmt(code: u16, k: u32) -> Instruction {
    Instruction {
        code,
        jt: 0,
        jf: 0,
        k,
    }
}
pub fn compile(
    profile: &Profile,
    arch: Architecture,
    max_insns: usize,
) -> Result<CompiledPolicy, String> {
    let numbers: BTreeSet<u32> = profile
        .calls
        .iter()
        .filter(|c| c.arch == arch)
        .map(|c| c.number)
        .collect();
    let mut ins = vec![stmt(0x20, 4)]; // load seccomp_data.nr
    for n in &numbers {
        ins.push(Instruction {
            code: 0x15,
            jt: 0,
            jf: 1,
            k: *n,
        });
        ins.push(stmt(0x06, 0x7fff0000));
    }
    ins.push(stmt(0x06, 0x00050001)); // ERRNO(1) for unobserved syscalls
    validate_program(&ins, max_insns)?;
    let explanations=profile.calls.iter().filter(|c|c.arch==arch).map(|c|format!("{} observed {} times; {} argument predicates emitted (argument predicates are withheld by default in BPF plan)",c.syscall,c.count,c.arguments.iter().filter(|a|a.predicate.is_some()).count())).collect();
    Ok(CompiledPolicy {
        arch,
        default_action: "errno(1)".into(),
        instructions: ins,
        explanations,
    })
}
pub fn validate_program(ins: &[Instruction], max_insns: usize) -> Result<(), String> {
    if ins.is_empty() {
        return Err("program is empty".into());
    }
    if ins.len() > max_insns || ins.len() > MAX_PROGRAM_INSNS {
        return Err(format!(
            "instruction count {} exceeds limit {}",
            ins.len(),
            max_insns.min(MAX_PROGRAM_INSNS)
        ));
    }
    for (i, x) in ins.iter().enumerate() {
        if x.code == 0x15 {
            for off in [x.jt, x.jf] {
                let target = i + 1 + off as usize;
                if target >= ins.len() {
                    return Err(format!("jump at instruction {i} targets outside program"));
                }
            }
        }
    }
    if !matches!(ins.last().map(|i| i.code), Some(0x06)) {
        return Err("program must terminate with a return instruction".into());
    }
    Ok(())
}

pub fn compare(a: &Profile, b: &Profile) -> serde_json::Value {
    let aa: BTreeSet<_> = a
        .calls
        .iter()
        .map(|c| (c.arch, c.syscall.as_str()))
        .collect();
    let bb: BTreeSet<_> = b
        .calls
        .iter()
        .map(|c| (c.arch, c.syscall.as_str()))
        .collect();
    serde_json::json!({"added":bb.difference(&aa).map(|(a,s)|format!("{}:{s}",serde_json::to_value(a).unwrap().as_str().unwrap())).collect::<Vec<_>>(),"removed":aa.difference(&bb).map(|(a,s)|format!("{}:{s}",serde_json::to_value(a).unwrap().as_str().unwrap())).collect::<Vec<_>>()})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_keeps_rare_and_variable_arguments_unrestricted() {
        let input = (0..3)
            .map(|_| r#"{"arch":"x86_64","syscall":"openat","args":[257,1]}"#)
            .collect::<Vec<_>>()
            .join("\n");
        let (e, d) = parse_trace(&input, 10000, 10).unwrap();
        let p = profile(&e, d);
        assert_eq!(p.calls[0].arguments[0].predicate, None);
        assert_eq!(p.calls[0].arguments[1].distinct_values, 1);
    }
    #[test]
    fn parser_and_bpf_bounds_are_checked() {
        assert!(parse_trace("{}", 1, 1).is_err());
        let p = Profile {
            events: 0,
            calls: vec![],
            diagnostics: vec![],
        };
        assert!(compile(&p, Architecture::X86_64, 1).is_err());
        let bad = vec![
            Instruction {
                code: 0x15,
                jt: 10,
                jf: 0,
                k: 0,
            },
            stmt(0x06, 0),
        ];
        assert!(validate_program(&bad, 10).is_err());
    }
}
