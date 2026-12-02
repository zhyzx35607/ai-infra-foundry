use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Read};

pub const MAX_LINE_BYTES: usize = 64 * 1024;
pub const MAX_TRACE_RECORDS: usize = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Architecture { X86_64, Aarch64 }

impl Architecture {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value { "x86_64" => Ok(Self::X86_64), "aarch64" => Ok(Self::Aarch64), _ => Err(format!("unsupported architecture: {value}")) }
    }
    pub fn as_str(self) -> &'static str { match self { Self::X86_64 => "x86_64", Self::Aarch64 => "aarch64" } }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Syscall { pub architecture: Architecture, pub name: String }

impl Syscall {
    pub fn new(architecture: Architecture, name: &str) -> Result<Self, String> {
        if !catalog(architecture).contains(&name) { return Err(format!("unsupported syscall {}:{name}", architecture.as_str())); }
        Ok(Self { architecture, name: name.to_owned() })
    }
}

pub fn catalog(architecture: Architecture) -> &'static [&'static str] {
    match architecture {
        Architecture::X86_64 => &["read", "write", "open", "openat", "close", "stat", "fstat", "newfstatat", "lseek", "mmap", "mprotect", "munmap", "brk", "rt_sigaction", "rt_sigprocmask", "rt_sigreturn", "ioctl", "pread64", "pwrite64", "readv", "writev", "access", "pipe", "select", "sched_yield", "mremap", "msync", "mincore", "madvise", "dup", "dup2", "nanosleep", "getpid", "socket", "connect", "accept", "sendto", "recvfrom", "sendmsg", "recvmsg", "shutdown", "bind", "listen", "getsockname", "getpeername", "socketpair", "clone", "fork", "vfork", "execve", "exit", "wait4", "kill", "uname", "fcntl", "flock", "fsync", "fdatasync", "truncate", "ftruncate", "getdents", "getcwd", "chdir", "fchdir", "rename", "mkdir", "rmdir", "unlink", "symlink", "readlink", "chmod", "fchmod", "chown", "fchown", "umask", "gettimeofday", "getrlimit", "getrusage", "sysinfo", "times", "getuid", "getgid", "geteuid", "getegid", "getppid", "getpgrp", "setsid", "setpgid", "getgroups", "setgroups", "getresuid", "getresgid", "gettid", "futex", "set_thread_area", "epoll_create", "epoll_ctl", "epoll_wait", "clock_gettime", "clock_nanosleep", "exit_group", "tgkill", "openat2", "statx", "getrandom", "memfd_create", "eventfd2", "epoll_create1", "pipe2", "dup3", "accept4", "rseq", "prlimit64", "arch_prctl", "set_robust_list", "prctl", "seccomp"],
        Architecture::Aarch64 => &["io_setup", "io_destroy", "io_submit", "io_cancel", "io_getevents", "setxattr", "lsetxattr", "fsetxattr", "getxattr", "lgetxattr", "fgetxattr", "listxattr", "llistxattr", "flistxattr", "removexattr", "lremovexattr", "fremovexattr", "getcwd", "lookup_dcookie", "eventfd2", "epoll_create1", "epoll_ctl", "epoll_pwait", "dup", "dup3", "fcntl", "inotify_init1", "inotify_add_watch", "inotify_rm_watch", "ioctl", "ioprio_set", "ioprio_get", "flock", "mknodat", "mkdirat", "unlinkat", "symlinkat", "linkat", "renameat", "umount2", "mount", "pivot_root", "nfsservctl", "statfs", "fstatfs", "truncate", "ftruncate", "fallocate", "faccessat", "chdir", "fchdir", "chroot", "fchmod", "fchmodat", "fchownat", "fchown", "openat", "close", "vhangup", "pipe2", "quotactl", "getdents64", "lseek", "read", "write", "readv", "writev", "pread64", "pwrite64", "preadv", "pwritev", "sendfile", "pselect6", "ppoll", "signalfd4", "vmsplice", "splice", "tee", "readlinkat", "fstatat", "fstat", "sync", "fsync", "fdatasync", "sync_file_range", "timerfd_create", "timerfd_settime", "timerfd_gettime", "utimensat", "acct", "capget", "capset", "personality", "exit", "exit_group", "waitid", "set_tid_address", "unshare", "futex", "set_robust_list", "get_robust_list", "nanosleep", "getitimer", "setitimer", "kexec_load", "init_module", "delete_module", "timer_create", "timer_gettime", "timer_getoverrun", "timer_settime", "timer_delete", "clock_settime", "clock_gettime", "clock_getres", "clock_nanosleep", "syslog", "ptrace", "sched_setparam", "sched_setscheduler", "sched_getscheduler", "sched_getparam", "sched_setaffinity", "sched_getaffinity", "sched_yield", "sched_get_priority_max", "sched_get_priority_min", "sched_rr_get_interval", "restart_syscall", "kill", "tkill", "tgkill", "sigaltstack", "rt_sigsuspend", "rt_sigaction", "rt_sigprocmask", "rt_sigpending", "rt_sigtimedwait", "rt_sigqueueinfo", "rt_sigreturn", "setpriority", "getpriority", "reboot", "setregid", "setgid", "setreuid", "setuid", "setresuid", "getresuid", "setresgid", "getresgid", "setfsuid", "setfsgid", "times", "setpgid", "getpgid", "getsid", "setsid", "getgroups", "setgroups", "uname", "sethostname", "setdomainname", "getrlimit", "setrlimit", "getrusage", "umask", "prctl", "getcpu", "gettimeofday", "settimeofday", "adjtimex", "getpid", "getppid", "getuid", "geteuid", "getgid", "getegid", "gettid", "sysinfo", "mq_open", "mq_unlink", "mq_timedsend", "mq_timedreceive", "mq_notify", "mq_getsetattr", "msgget", "msgctl", "msgrcv", "msgsnd", "semget", "semctl", "semtimedop", "semop", "shmget", "shmctl", "shmat", "shmdt", "socket", "socketpair", "bind", "listen", "accept", "connect", "getsockname", "getpeername", "sendto", "recvfrom", "setsockopt", "getsockopt", "shutdown", "sendmsg", "recvmsg", "readahead", "brk", "munmap", "mremap", "add_key", "request_key", "keyctl", "clone", "execve", "mmap", "fadvise64", "swapon", "swapoff", "mprotect", "msync", "mlock", "munlock", "mlockall", "munlockall", "mincore", "madvise", "remap_file_pages", "mbind", "get_mempolicy", "set_mempolicy", "migrate_pages", "move_pages", "rt_tgsigqueueinfo", "perf_event_open", "accept4", "recvmmsg", "wait4", "prlimit64", "fanotify_init", "fanotify_mark", "name_to_handle_at", "open_by_handle_at", "clock_gettime", "clock_getres", "clock_nanosleep", "syncfs", "setns", "sendmmsg", "process_vm_readv", "process_vm_writev", "kcmp", "finit_module", "sched_setattr", "sched_getattr", "renameat2", "seccomp", "getrandom", "memfd_create", "bpf", "execveat", "userfaultfd", "membarrier", "mlock2", "copy_file_range", "preadv2", "pwritev2", "pkey_mprotect", "pkey_alloc", "pkey_free", "statx", "io_pgetevents", "rseq", "kexec_file_load", "pidfd_send_signal", "io_uring_setup", "io_uring_enter", "io_uring_register", "open_tree", "move_mount", "fsopen", "fsconfig", "fsmount", "fspick", "pidfd_open", "clone3", "close_range", "openat2", "pidfd_getfd", "faccessat2", "process_madvise", "epoll_pwait2", "mount_setattr", "quotactl_fd", "landlock_create_ruleset", "landlock_add_rule", "landlock_restrict_self", "memfd_secret", "process_mrelease", "futex_waitv", "set_mempolicy_home_node"],
    }
}

pub fn requirements(capability: &str) -> Option<&'static [&'static str]> {
    match capability {
        "filesystem_read" => Some(&["openat", "close", "read", "newfstatat"]),
        "filesystem_write" => Some(&["openat", "close", "write", "fsync"]),
        "network_client" => Some(&["socket", "connect", "sendto", "recvfrom"]),
        "network_server" => Some(&["socket", "bind", "listen", "accept"]),
        "process_spawn" => Some(&["clone", "execve", "wait4"]),
        "threads" => Some(&["clone", "futex", "set_robust_list"]),
        "clock" => Some(&["clock_gettime", "clock_nanosleep"]),
        "random" => Some(&["getrandom"]),
        "signals" => Some(&["rt_sigaction", "rt_sigprocmask", "rt_sigreturn"]),
        _ => None,
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityInput { pub architecture: String, pub capabilities: Vec<String>, #[serde(default)] pub required: Vec<String> }

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TraceRecord { architecture: String, syscall: String, #[serde(default)] count: u64 }

#[derive(Debug, Serialize)]
pub struct Allowance { pub syscall: Syscall, pub provenance: Vec<String>, pub frequency: u64 }
#[derive(Debug, Serialize)]
pub struct Reduction { pub catalog_syscalls: usize, pub allowed_syscalls: usize, pub removed_syscalls: usize, pub reduction_percent: f64 }
#[derive(Debug, Serialize)]
pub struct Report { pub architecture: Architecture, pub proposed_policy: Vec<Allowance>, pub removed_calls: Vec<Syscall>, pub unresolved_requirements: Vec<String>, pub unexplained_allowances: Vec<Syscall>, pub reduction: Reduction }

pub fn parse_trace<R: BufRead>(reader: R) -> Result<BTreeMap<Syscall, u64>, String> {
    let mut frequencies = BTreeMap::new();
    for (index, line) in reader.lines().enumerate() {
        let line_no = index + 1;
        let line = line.map_err(|e| format!("line {line_no}: {e}"))?;
        if line.len() > MAX_LINE_BYTES { return Err(format!("line {line_no}: record exceeds {MAX_LINE_BYTES} bytes")); }
        if line.trim().is_empty() { continue; }
        if frequencies.len() >= MAX_TRACE_RECORDS { return Err(format!("line {line_no}: trace record limit exceeded")); }
        let record: TraceRecord = serde_json::from_str(&line).map_err(|e| format!("line {line_no}: malformed trace record: {e}"))?;
        let architecture = Architecture::parse(&record.architecture).map_err(|e| format!("line {line_no}: {e}"))?;
        let syscall = Syscall::new(architecture, &record.syscall).map_err(|e| format!("line {line_no}: {e}"))?;
        let count = if record.count == 0 { 1 } else { record.count };
        let current = frequencies.entry(syscall).or_insert(0_u64);
        *current = current.checked_add(count).ok_or_else(|| format!("line {line_no}: syscall frequency overflow"))?;
    }
    Ok(frequencies)
}

pub fn minimize(input: CapabilityInput, observed: BTreeMap<Syscall, u64>) -> Result<Report, String> {
    let architecture = Architecture::parse(&input.architecture)?;
    let supported: BTreeSet<&str> = catalog(architecture).iter().copied().collect();
    let mut needs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut unresolved = BTreeSet::new();
    for capability in input.capabilities {
        match requirements(&capability) {
            Some(names) => for name in names { if supported.contains(name) { needs.entry((*name).to_owned()).or_default().insert(format!("capability:{capability}")); } else { unresolved.insert(format!("capability:{capability} requires unsupported syscall {name} on {}", architecture.as_str())); } },
            None => { unresolved.insert(format!("unknown capability:{capability}")); }
        }
    }
    for name in input.required {
        match Syscall::new(architecture, &name) { Ok(call) => { needs.entry(name.clone()).or_default().insert("explicit_requirement".to_owned()); let _ = call; }, Err(_) => { unresolved.insert(format!("required syscall {name} is unsupported on {}", architecture.as_str())); } }
    }
    let mut frequencies = BTreeMap::new();
    let mut unexplained = Vec::new();
    for (call, count) in observed {
        if call.architecture != architecture { return Err(format!("trace architecture {} does not match capability architecture {}", call.architecture.as_str(), architecture.as_str())); }
        frequencies.insert(call.name.clone(), count);
        if !needs.contains_key(&call.name) { unexplained.push(call); }
    }
    let observed_names: BTreeSet<String> = frequencies.keys().cloned().collect();
    let allowed: BTreeSet<String> = needs.keys().cloned().chain(observed_names.iter().cloned()).collect();
    let proposed_policy = allowed.iter().map(|name| {
        let mut provenance = needs.get(name).cloned().unwrap_or_default();
        if observed_names.contains(name) { provenance.insert("observed_trace".to_owned()); }
        Allowance { syscall: Syscall { architecture, name: name.clone() }, provenance: provenance.into_iter().collect(), frequency: *frequencies.get(name).unwrap_or(&0) }
    }).collect();
    let removed_calls = supported.iter().filter(|name| !allowed.contains(**name)).map(|name| Syscall { architecture, name: (*name).to_string() }).collect();
    let catalog_syscalls = supported.len();
    let allowed_syscalls = allowed.len();
    Ok(Report { architecture, proposed_policy, removed_calls, unresolved_requirements: unresolved.into_iter().collect(), unexplained_allowances: unexplained, reduction: Reduction { catalog_syscalls, allowed_syscalls, removed_syscalls: catalog_syscalls - allowed_syscalls, reduction_percent: if catalog_syscalls == 0 { 0.0 } else { ((catalog_syscalls - allowed_syscalls) as f64 * 100.0) / catalog_syscalls as f64 } } })
}

pub fn read_capabilities<R: Read>(reader: R) -> Result<CapabilityInput, String> {
    let mut bytes = Vec::new();
    reader.take(1024 * 1024).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() >= 1024 * 1024 { return Err("capability input exceeds 1 MiB".to_owned()); }
    serde_json::from_slice(&bytes).map_err(|e| format!("malformed capability input: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trace_architecture_and_aggregation_are_checked() {
        let data = b"{\"architecture\":\"x86_64\",\"syscall\":\"read\",\"count\":2}\n{\"architecture\":\"x86_64\",\"syscall\":\"read\"}\n";
        assert_eq!(parse_trace(&data[..]).unwrap().values().next(), Some(&3));
        assert!(parse_trace(&b"{\"architecture\":\"mips\",\"syscall\":\"read\"}\n"[..]).unwrap_err().contains("unsupported architecture"));
        assert!(parse_trace(&b"nope\n"[..]).unwrap_err().contains("malformed"));
    }
    #[test]
    fn requirements_survive_and_trace_only_calls_are_flagged_deterministically() {
        let input = CapabilityInput { architecture: "x86_64".into(), capabilities: vec!["filesystem_read".into()], required: vec!["getpid".into()] };
        let observed = parse_trace(&b"{\"architecture\":\"x86_64\",\"syscall\":\"write\"}\n"[..]).unwrap();
        let report = minimize(input, observed).unwrap();
        assert!(report.proposed_policy.iter().any(|a| a.syscall.name == "read" && a.provenance.iter().any(|p| p == "capability:filesystem_read")));
        assert_eq!(report.unexplained_allowances[0].name, "write");
        assert!(report.removed_calls.iter().any(|c| c.name == "execve"));
    }
    #[test]
    fn unsupported_requirement_is_unresolved() {
        let input = CapabilityInput { architecture: "aarch64".into(), capabilities: vec![], required: vec!["set_thread_area".into()] };
        let report = minimize(input, BTreeMap::new()).unwrap();
        assert_eq!(report.unresolved_requirements.len(), 1);
    }
}
