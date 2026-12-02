use clap::Parser;
use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet}, fs, path::PathBuf, process::ExitCode};

const MAX_INPUT: u64 = 4 * 1024 * 1024;

#[derive(Parser)]
#[command(about = "Compare declared syscall policies, traces, and architecture tables offline")]
struct Args {
    #[arg(long)] policy: PathBuf,
    #[arg(long)] trace: PathBuf,
    #[arg(long)] tables: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy { schema_version: u32, architectures: Vec<PolicyArch> }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyArch { architecture: String, allowed: Vec<u32>, denied: Vec<u32> }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Trace { schema_version: u32, architecture: String, syscalls: Vec<u32> }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tables { schema_version: u32, architectures: BTreeMap<String, BTreeMap<u32, String>> }
#[derive(Serialize)]
struct Report { schema_version: u32, analyses: Vec<Analysis> }
#[derive(Serialize)]
struct Analysis {
    architecture: String,
    policy_allowed_count: usize,
    observed_count: usize,
    covered_count: usize,
    unobserved_allowed: Vec<Syscall>,
    observed_but_denied: Vec<Syscall>,
    unknown_policy_numbers: Vec<u32>,
    unknown_observed_numbers: Vec<u32>,
}
#[derive(Serialize)]
struct Syscall { number: u32, name: String }

fn read_json<T: for<'de> Deserialize<'de>>(path: &PathBuf) -> Result<T, String> {
    let meta = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.len() > MAX_INPUT { return Err(format!("{} exceeds 4 MiB", path.display())); }
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn run(args: Args) -> Result<Report, String> {
    let policy: Policy = read_json(&args.policy)?;
    let trace: Trace = read_json(&args.trace)?;
    let tables: Tables = read_json(&args.tables)?;
    if policy.schema_version != 1 || trace.schema_version != 1 || tables.schema_version != 1 {
        return Err("unsupported schema_version (expected 1)".into());
    }
    if policy.architectures.is_empty() || policy.architectures.len() > 64 || trace.syscalls.len() > 1_000_000 {
        return Err("input exceeds architecture or trace bounds".into());
    }
    if tables.architectures.len() > 64 || tables.architectures.values().any(|t| t.len() > 100_000) {
        return Err("syscall table exceeds bounds".into());
    }
    let observed: BTreeSet<u32> = trace.syscalls.into_iter().collect();
    let mut seen_arches = BTreeSet::new();
    let mut analyses = Vec::new();
    for arch in policy.architectures {
        if !seen_arches.insert(arch.architecture.clone()) { return Err(format!("duplicate architecture {}", arch.architecture)); }
        let table = tables.architectures.get(&arch.architecture).ok_or_else(|| format!("missing table for {}", arch.architecture))?;
        let allowed: BTreeSet<u32> = arch.allowed.into_iter().collect();
        let denied: BTreeSet<u32> = arch.denied.into_iter().collect();
        if !allowed.is_disjoint(&denied) { return Err(format!("{} has syscall numbers both allowed and denied", arch.architecture)); }
        let applicable = if trace.architecture == arch.architecture { &observed } else { &BTreeSet::new() };
        let resolve = |n: &u32| Syscall { number: *n, name: table.get(n).cloned().unwrap_or_else(|| format!("unknown_{n}")) };
        let known_allowed: BTreeSet<u32> = allowed.intersection(&table.keys().copied().collect()).copied().collect();
        let covered = known_allowed.intersection(applicable).count();
        let unobserved_allowed = known_allowed.difference(applicable).map(resolve).collect();
        let observed_but_denied = applicable.intersection(&denied).map(resolve).collect();
        let unknown_policy_numbers = allowed.union(&denied).filter(|n| !table.contains_key(n)).copied().collect();
        let unknown_observed_numbers = applicable.iter().filter(|n| !table.contains_key(n)).copied().collect();
        analyses.push(Analysis { architecture: arch.architecture, policy_allowed_count: allowed.len(), observed_count: applicable.len(), covered_count: covered, unobserved_allowed, observed_but_denied, unknown_policy_numbers, unknown_observed_numbers });
    }
    if !seen_arches.contains(&trace.architecture) { return Err(format!("trace architecture {} has no declared policy", trace.architecture)); }
    Ok(Report { schema_version: 1, analyses })
}

fn main() -> ExitCode {
    let args = Args::parse();
    match run(args).and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string())) {
        Ok(json) => { println!("{json}"); ExitCode::SUCCESS },
        Err(e) => { eprintln!("error: {e}"); ExitCode::from(2) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identifies_coverage_gaps_and_unknowns() {
        let d = std::env::temp_dir().join(format!("syscall-analyzer-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("p"), r#"{"schema_version":1,"architectures":[{"architecture":"x86_64","allowed":[0,1,999],"denied":[2]}]}"#).unwrap();
        fs::write(d.join("t"), r#"{"schema_version":1,"architecture":"x86_64","syscalls":[0,2,888]}"#).unwrap();
        fs::write(d.join("s"), r#"{"schema_version":1,"architectures":{"x86_64":{"0":"read","1":"write","2":"open"}}}"#).unwrap();
        let r = run(Args { policy:d.join("p"), trace:d.join("t"), tables:d.join("s") }).unwrap();
        let a = &r.analyses[0];
        assert_eq!((a.policy_allowed_count,a.observed_count,a.covered_count),(3,3,1));
        assert_eq!(a.unobserved_allowed.len(),1);
        assert_eq!(a.observed_but_denied[0].name,"open");
        assert_eq!(a.unknown_policy_numbers,vec![999]);
        assert_eq!(a.unknown_observed_numbers,vec![888]);
        fs::remove_dir_all(d).unwrap();
    }
}
