use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

pub const CATALOG_VERSION: &str = "linux-syscalls-6.8";

#[derive(Clone, Debug, Deserialize)]
pub struct Input {
    pub application: String,
    pub requirements: Vec<String>,
    pub targets: Vec<Target>,
    #[serde(default)]
    pub severity: SeverityConfig,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Target {
    pub name: String,
    pub architecture: String,
    pub kernel_profile: String,
    pub rules: Vec<Rule>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum Rule {
    Name(String),
    Detailed { syscall: String, #[serde(default)] action: String },
}

impl Rule {
    fn syscall(&self) -> &str {
        match self { Self::Name(name) => name, Self::Detailed { syscall, .. } => syscall }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct SeverityConfig {
    pub missing: String,
    pub unknown: String,
    pub overbroad: String,
    pub drift: String,
    pub unreachable: String,
}
impl Default for SeverityConfig {
    fn default() -> Self { Self { missing: "error".into(), unknown: "warning".into(), overbroad: "warning".into(), drift: "warning".into(), unreachable: "info".into() } }
}

#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub id: String,
    pub severity: String,
    pub target: String,
    pub syscall: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct TargetSummary {
    pub target: String,
    pub architecture: String,
    pub profile: String,
    pub required: usize,
    pub allowed_required: usize,
    pub finding_count: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub catalog_version: String,
    pub application: String,
    pub summaries: Vec<TargetSummary>,
    pub findings: Vec<Finding>,
}

#[derive(Debug)]
pub enum AnalyzeError { InvalidInput(String) }
impl fmt::Display for AnalyzeError { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { match self { Self::InvalidInput(s) => write!(f, "{s}") } } }
impl std::error::Error for AnalyzeError {}

#[derive(Clone, Copy)]
struct Syscall { name: &'static str, x86_64: Option<u32>, aarch64: Option<u32>, x86: Option<u32> }

// Linux syscall numbers are versioned with the catalog. None denotes an ABI gap.
const SYSCALLS: &[Syscall] = &[
    Syscall { name:"read", x86_64:Some(0), aarch64:Some(63), x86:Some(3) },
    Syscall { name:"write", x86_64:Some(1), aarch64:Some(64), x86:Some(4) },
    Syscall { name:"open", x86_64:Some(2), aarch64:None, x86:Some(5) },
    Syscall { name:"close", x86_64:Some(3), aarch64:Some(57), x86:Some(6) },
    Syscall { name:"stat", x86_64:Some(4), aarch64:None, x86:Some(106) },
    Syscall { name:"fstat", x86_64:Some(5), aarch64:Some(80), x86:Some(108) },
    Syscall { name:"mmap", x86_64:Some(9), aarch64:Some(222), x86:Some(90) },
    Syscall { name:"mprotect", x86_64:Some(10), aarch64:Some(226), x86:Some(125) },
    Syscall { name:"munmap", x86_64:Some(11), aarch64:Some(215), x86:Some(91) },
    Syscall { name:"brk", x86_64:Some(12), aarch64:Some(214), x86:Some(45) },
    Syscall { name:"rt_sigaction", x86_64:Some(13), aarch64:Some(134), x86:Some(174) },
    Syscall { name:"rt_sigprocmask", x86_64:Some(14), aarch64:Some(135), x86:Some(175) },
    Syscall { name:"ioctl", x86_64:Some(16), aarch64:Some(29), x86:Some( ioctl_x86() ) },
    Syscall { name:"pread64", x86_64:Some(17), aarch64:Some(67), x86:Some(180) },
    Syscall { name:"writev", x86_64:Some(20), aarch64:Some(66), x86:Some(146) },
    Syscall { name:"access", x86_64:Some(21), aarch64:None, x86:Some(33) },
    Syscall { name:"pipe", x86_64:Some(22), aarch64:None, x86:Some(42) },
    Syscall { name:"select", x86_64:Some(23), aarch64:None, x86:Some(82) },
    Syscall { name:"sched_yield", x86_64:Some(24), aarch64:Some(124), x86:Some(158) },
    Syscall { name:"mremap", x86_64:Some(25), aarch64:Some(216), x86:Some(163) },
    Syscall { name:"dup", x86_64:Some(32), aarch64:Some(23), x86:Some(41) },
    Syscall { name:"dup2", x86_64:Some(33), aarch64:None, x86:Some(63) },
    Syscall { name:"nanosleep", x86_64:Some(35), aarch64:Some(101), x86:Some(162) },
    Syscall { name:"getpid", x86_64:Some(39), aarch64:Some(172), x86:Some(20) },
    Syscall { name:"socket", x86_64:Some(41), aarch64:Some(198), x86:Some(359) },
    Syscall { name:"connect", x86_64:Some(42), aarch64:Some(203), x86:Some(362) },
    Syscall { name:"accept", x86_64:Some(43), aarch64:Some(202), x86:Some(363) },
    Syscall { name:"sendto", x86_64:Some(44), aarch64:Some(206), x86:Some(369) },
    Syscall { name:"recvfrom", x86_64:Some(45), aarch64:Some(207), x86:Some(371) },
    Syscall { name:"sendmsg", x86_64:Some(46), aarch64:Some(211), x86:Some(370) },
    Syscall { name:"recvmsg", x86_64:Some(47), aarch64:Some(212), x86:Some(372) },
    Syscall { name:"shutdown", x86_64:Some(48), aarch64:Some(210), x86:Some(373) },
    Syscall { name:"bind", x86_64:Some(49), aarch64:Some(200), x86:Some(361) },
    Syscall { name:"listen", x86_64:Some(50), aarch64:Some(201), x86:Some(364) },
    Syscall { name:"getsockname", x86_64:Some(51), aarch64:Some(204), x86:Some(367) },
    Syscall { name:"getpeername", x86_64:Some(52), aarch64:Some(205), x86:Some(368) },
    Syscall { name:"socketpair", x86_64:Some(53), aarch64:Some(199), x86:Some(360) },
    Syscall { name:"clone", x86_64:Some(56), aarch64:Some(220), x86:Some(120) },
    Syscall { name:"fork", x86_64:Some(57), aarch64:None, x86:Some(2) },
    Syscall { name:"vfork", x86_64:Some(58), aarch64:None, x86:Some(190) },
    Syscall { name:"execve", x86_64:Some(59), aarch64:Some(221), x86:Some(11) },
    Syscall { name:"exit", x86_64:Some(60), aarch64:Some(93), x86:Some(1) },
    Syscall { name:"wait4", x86_64:Some(61), aarch64:Some(260), x86:Some(114) },
    Syscall { name:"kill", x86_64:Some(62), aarch64:Some(129), x86:Some(37) },
    Syscall { name:"fcntl", x86_64:Some(72), aarch64:Some(25), x86:Some(55) },
    Syscall { name:"fsync", x86_64:Some(74), aarch64:Some(82), x86:Some(118) },
    Syscall { name:"getcwd", x86_64:Some(79), aarch64:Some(17), x86:Some(183) },
    Syscall { name:"chdir", x86_64:Some(80), aarch64:Some(49), x86:Some(12) },
    Syscall { name:"mkdir", x86_64:Some(83), aarch64:None, x86:Some(39) },
    Syscall { name:"rmdir", x86_64:Some(84), aarch64:None, x86:Some(40) },
    Syscall { name:"unlink", x86_64:Some(87), aarch64:None, x86:Some(10) },
    Syscall { name:"readlink", x86_64:Some(89), aarch64:None, x86:Some(85) },
    Syscall { name:"gettimeofday", x86_64:Some(96), aarch64:None, x86:Some(78) },
    Syscall { name:"getuid", x86_64:Some(102), aarch64:Some(174), x86:Some(24) },
    Syscall { name:"getgid", x86_64:Some(104), aarch64:Some(176), x86:Some(47) },
    Syscall { name:"geteuid", x86_64:Some(107), aarch64:Some(175), x86:Some(49) },
    Syscall { name:"getegid", x86_64:Some(108), aarch64:Some(177), x86:Some(50) },
    Syscall { name:"getppid", x86_64:Some(110), aarch64:Some(173), x86:Some(64) },
    Syscall { name:"getpgrp", x86_64:Some(111), aarch64:Some(155), x86:Some(65) },
    Syscall { name:"setsid", x86_64:Some(112), aarch64:Some(157), x86:Some(66) },
    Syscall { name:"setuid", x86_64:Some(105), aarch64:Some(146), x86:Some(23) },
    Syscall { name:"setgid", x86_64:Some(106), aarch64:Some(144), x86:Some(46) },
    Syscall { name:"ptrace", x86_64:Some(101), aarch64:Some(117), x86:Some(26) },
    Syscall { name:"prctl", x86_64:Some(157), aarch64:Some(167), x86:Some(172) },
    Syscall { name:"arch_prctl", x86_64:Some(158), aarch64:None, x86:None },
    Syscall { name:"mount", x86_64:Some(165), aarch64:Some(40), x86:Some(21) },
    Syscall { name:"umount2", x86_64:Some(166), aarch64:Some(39), x86:Some(52) },
    Syscall { name:"reboot", x86_64:Some(169), aarch64:Some(142), x86:Some(88) },
    Syscall { name:"gettid", x86_64:Some(186), aarch64:Some(178), x86:Some(224) },
    Syscall { name:"futex", x86_64:Some(202), aarch64:Some(98), x86:Some(240) },
    Syscall { name:"getdents64", x86_64:Some(217), aarch64:Some(61), x86:Some(220) },
    Syscall { name:"set_tid_address", x86_64:Some(218), aarch64:Some(96), x86:Some(258) },
    Syscall { name:"clock_gettime", x86_64:Some(228), aarch64:Some(113), x86:Some(265) },
    Syscall { name:"exit_group", x86_64:Some(231), aarch64:Some(94), x86:Some(252) },
    Syscall { name:"openat", x86_64:Some(257), aarch64:Some(56), x86:Some(295) },
    Syscall { name:"newfstatat", x86_64:Some(262), aarch64:Some(79), x86:Some(300) },
    Syscall { name:"ppoll", x86_64:Some(271), aarch64:Some(73), x86:Some(309) },
    Syscall { name:"set_robust_list", x86_64:Some(273), aarch64:Some(99), x86:Some(311) },
    Syscall { name:"eventfd2", x86_64:Some(290), aarch64:Some(19), x86:Some(328) },
    Syscall { name:"epoll_create1", x86_64:Some(291), aarch64:Some(20), x86:Some(329) },
    Syscall { name:"epoll_ctl", x86_64:Some(233), aarch64:Some(21), x86:Some(255) },
    Syscall { name:"epoll_wait", x86_64:Some(232), aarch64:None, x86:Some(256) },
    Syscall { name:"epoll_pwait", x86_64:Some(281), aarch64:Some(22), x86:Some(319) },
    Syscall { name:"accept4", x86_64:Some(288), aarch64:Some(242), x86:Some(364) },
    Syscall { name:"pipe2", x86_64:Some(293), aarch64:Some(59), x86:Some(331) },
    Syscall { name:"preadv", x86_64:Some(295), aarch64:Some(69), x86:Some(333) },
    Syscall { name:"pwritev", x86_64:Some(296), aarch64:Some(70), x86:Some(334) },
    Syscall { name:"prlimit64", x86_64:Some(302), aarch64:Some(261), x86:Some(340) },
    Syscall { name:"getrandom", x86_64:Some(318), aarch64:Some(278), x86:Some(355) },
    Syscall { name:"memfd_create", x86_64:Some(319), aarch64:Some(279), x86:Some(356) },
    Syscall { name:"statx", x86_64:Some(332), aarch64:Some(291), x86:Some(383) },
    Syscall { name:"rseq", x86_64:Some(334), aarch64:Some(293), x86:Some(386) },
    Syscall { name:"clone3", x86_64:Some(435), aarch64:Some(435), x86:Some(435) },
    Syscall { name:"openat2", x86_64:Some(437), aarch64:Some(437), x86:Some(437) },
    Syscall { name:"faccessat2", x86_64:Some(439), aarch64:Some(439), x86:Some(439) },
    Syscall { name:"close_range", x86_64:Some(436), aarch64:Some(436), x86:Some(436) },
    Syscall { name:"io_uring_setup", x86_64:Some(425), aarch64:Some(425), x86:Some(425) },
    Syscall { name:"pidfd_open", x86_64:Some(434), aarch64:Some(434), x86:Some(434) },
    Syscall { name:"landlock_create_ruleset", x86_64:Some(444), aarch64:Some(444), x86:Some(444) },
    Syscall { name:"fchmodat2", x86_64:Some(452), aarch64:Some(452), x86:Some(452) },
];

const fn ioctl_x86() -> u32 { 54 }

fn canonical(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() { "fstatat" | "fstatat64" => "newfstatat".into(), "umount" => "umount2".into(), "_newselect" => "select".into(), n => n.to_owned() }
}
fn arch_slot(arch: &str) -> Option<usize> { match arch.to_ascii_lowercase().as_str() { "x86_64" | "amd64" => Some(0), "aarch64" | "arm64" => Some(1), "x86" | "i386" | "i686" => Some(2), _ => None } }
fn syscall_number(sys: &Syscall, slot: usize) -> Option<u32> { match slot { 0 => sys.x86_64, 1 => sys.aarch64, _ => sys.x86 } }
fn lookup(name: &str) -> Option<&'static Syscall> { let c = canonical(name); SYSCALLS.iter().find(|s| s.name == c) }
fn severity<'a>(config: &'a SeverityConfig, key: &str) -> &'a str { match key { "missing" => &config.missing, "unknown" => &config.unknown, "overbroad" => &config.overbroad, "drift" => &config.drift, _ => &config.unreachable } }
fn finding(id: &str, sev: &str, target: &Target, syscall: Option<&str>, message: String) -> Finding { Finding { id:id.into(), severity:sev.into(), target:target.name.clone(), syscall:syscall.map(str::to_owned), message } }

pub fn analyze(input: &Input) -> Result<Report, AnalyzeError> {
    if input.targets.is_empty() { return Err(AnalyzeError::InvalidInput("at least one target is required".into())); }
    let mut findings = Vec::new();
    let mut summaries = Vec::new();
    let required: BTreeSet<String> = input.requirements.iter().map(|s| canonical(s)).collect();
    for target in &input.targets {
        let slot = arch_slot(&target.architecture).ok_or_else(|| AnalyzeError::InvalidInput(format!("unsupported architecture '{}'", target.architecture)))?;
        let profile_version = parse_profile(&target.kernel_profile).ok_or_else(|| AnalyzeError::InvalidInput(format!("invalid kernel profile '{}'", target.kernel_profile)))?;
        let mut allowed = BTreeSet::new();
        let mut recognized = BTreeSet::new();
        for requirement in &required {
            match lookup(requirement) {
                None => findings.push(finding("SC_UNKNOWN_REQUIRED", severity(&input.severity,"unknown"), target, Some(requirement), format!("required syscall '{requirement}' is not in catalog {CATALOG_VERSION}"))),
                Some(syscall) => match syscall_number(syscall, slot) {
                    None => findings.push(finding("SC_ARCH_UNAVAILABLE", severity(&input.severity,"missing"), target, Some(requirement), format!("'{requirement}' has no syscall entry for {}", target.architecture))),
                    Some(n) if n > profile_version.max_number => findings.push(finding("SC_PROFILE_DRIFT", severity(&input.severity,"drift"), target, Some(requirement), format!("'{requirement}' number {n} is newer than profile {}", target.kernel_profile))),
                    Some(_) => { recognized.insert(requirement.clone()); }
                }
            }
        }
        let mut wildcard = false;
        for rule in &target.rules {
            let raw = rule.syscall();
            if raw == "*" || raw.eq_ignore_ascii_case("all") { wildcard = true; continue; }
            match raw.parse::<u32>() {
                Ok(number) => match SYSCALLS.iter().find(|s| syscall_number(s, slot) == Some(number)) {
                    Some(syscall) => { allowed.insert(syscall.name.to_owned()); }
                    None => findings.push(finding("SC_UNKNOWN_RULE", severity(&input.severity,"unknown"), target, Some(raw), format!("syscall number {number} is unknown for {}", target.architecture))),
                },
                Err(_) => match lookup(raw) {
                    Some(syscall) => { allowed.insert(syscall.name.to_owned()); }
                    None => findings.push(finding("SC_UNKNOWN_RULE", severity(&input.severity,"unknown"), target, Some(raw), format!("rule syscall '{raw}' is not in catalog"))),
                }
            }
        }
        if wildcard { findings.push(finding("SC_WILDCARD_ALLOW", severity(&input.severity,"overbroad"), target, Some("*"), "wildcard rule exposes every syscall".into())); }
        for req in &recognized {
            if !allowed.contains(req) && !wildcard { findings.push(finding("SC_MISSING_REQUIRED", severity(&input.severity,"missing"), target, Some(req), format!("required syscall '{req}' is not allowed"))); }
        }
        for rule in &allowed {
            if !recognized.contains(rule) { findings.push(finding("SC_UNREACHABLE_RULE", severity(&input.severity,"unreachable"), target, Some(rule), format!("allowed syscall '{rule}' is not declared as required"))); }
            if matches!(rule.as_str(), "ptrace" | "mount" | "umount2" | "reboot" | "kexec_load" | "init_module" | "delete_module") {
                findings.push(finding("SC_OVERBROAD_ALLOW", severity(&input.severity,"overbroad"), target, Some(rule), format!("high-impact syscall '{rule}' is explicitly allowed")));
            }
        }
        if profile_version.minor < 6 { findings.push(finding("SC_PROFILE_DRIFT", severity(&input.severity,"drift"), target, None, format!("profile {} predates catalog baseline 6.8", target.kernel_profile))); }
        let count = findings.iter().filter(|f| f.target == target.name).count();
        summaries.push(TargetSummary { target:target.name.clone(), architecture:target.architecture.clone(), profile:target.kernel_profile.clone(), required:input.requirements.len(), allowed_required:recognized.iter().filter(|r| allowed.contains(*r) || wildcard).count(), finding_count:count });
    }
    findings.sort_by(|a,b| (&a.target,&a.id,&a.syscall,&a.message).cmp(&(&b.target,&b.id,&b.syscall,&b.message)));
    summaries.sort_by(|a,b| a.target.cmp(&b.target));
    Ok(Report { catalog_version:CATALOG_VERSION.into(), application:input.application.clone(), summaries, findings })
}

struct Profile { minor: u32, max_number: u32 }
fn parse_profile(s: &str) -> Option<Profile> {
    let version = s.strip_prefix("linux-").unwrap_or(s);
    let mut parts = version.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    if major != 6 || parts.next().is_some() { return None; }
    let max_number = if minor < 3 { 331 } else if minor < 5 { 437 } else if minor < 7 { 450 } else { 452 };
    Some(Profile { minor, max_number })
}

pub fn parse_input(json: &str) -> Result<Input, serde_json::Error> { serde_json::from_str(json) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn architecture_numbers_aliases_and_findings_are_stable() {
        let input = parse_input(r#"{"application":"demo","requirements":["read","openat2","fstatat64","sendmsg"],"targets":[{"name":"amd","architecture":"amd64","kernel_profile":"linux-6.8","rules":["0","257","*","read"]},{"name":"arm","architecture":"arm64","kernel_profile":"6.4","rules":["63","221"]}]}"#).unwrap();
        let report = analyze(&input).unwrap();
        assert!(report.findings.iter().any(|f| f.id == "SC_WILDCARD_ALLOW"));
        assert!(report.findings.iter().any(|f| f.id == "SC_PROFILE_DRIFT" && f.target == "arm"));
        assert!(report.findings.iter().any(|f| f.id == "SC_MISSING_REQUIRED" && f.target == "arm" && f.syscall.as_deref() == Some("sendmsg")));
        assert_eq!(report.summaries[0].target, "amd");
    }
    #[test]
    fn reports_missing_and_unreachable_by_stable_ids() {
        let input = parse_input(r#"{"application":"svc","requirements":["read"],"targets":[{"name":"x","architecture":"x86_64","kernel_profile":"6.8","rules":["write"]}]}"#).unwrap();
        let report = analyze(&input).unwrap();
        assert!(report.findings.iter().any(|f| f.id == "SC_MISSING_REQUIRED"));
        assert!(report.findings.iter().any(|f| f.id == "SC_UNREACHABLE_RULE"));
    }
}
