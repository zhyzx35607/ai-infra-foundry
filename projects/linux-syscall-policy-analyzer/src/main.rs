use clap::Parser;
use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet}, fs::File, io::Read, path::PathBuf, process::ExitCode};

pub const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_ARCHITECTURES: usize = 64;
const MAX_TRACE_ENTRIES: usize = 1_000_000;
const MAX_TABLE_ENTRIES: usize = 100_000;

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
struct Tables { schema_version: u32, architectures: BTreeMap<String, BTreeMap<String, String>> }
#[derive(Serialize)]
struct Report { schema_version: u32, analyses: Vec<Analysis> }
#[derive(Serialize)]
struct Analysis {
    architecture: String,
    policy_allowed_count: usize,
    policy_denied_count: usize,
    observed_count: usize,
    covered_count: usize,
    unobserved_allowed: Vec<Syscall>,
    observed_but_denied: Vec<Syscall>,
    unknown_policy_numbers: Vec<u32>,
    unknown_observed_numbers: Vec<u32>,
}
#[derive(Serialize)]
struct Syscall { number: u32, name: String }

fn read_bounded(path: &PathBuf) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take((MAX_INPUT_BYTES + 1) as u64).read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() > MAX_INPUT_BYTES { return Err(format!("{} exceeds {} byte limit", path.display(), MAX_INPUT_BYTES)); }
    Ok(bytes)
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &PathBuf) -> Result<T, String> {
    serde_json::from_slice(&read_bounded(path)?).map_err(|e| format!("{}: {e}", path.display()))
}

fn valid_architecture(arch: &str) -> bool {
    !arch.is_empty() && arch.len() <= 32 && arch.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn run(args: Args) -> Result<Report, String> {
    let policy: Policy = read_json(&args.policy)?;
    let trace: Trace = read_json(&args.trace)?;
    let raw_tables: Tables = read_json(&args.tables)?;
    if policy.schema_version != 1 || trace.schema_version != 1 || raw_tables.schema_version != 1 {
        return Err("unsupported schema_version (expected 1)".into());
    }
    if policy.architectures.is_empty() || policy.architectures.len() > MAX_ARCHITECTURES || trace.syscalls.len() > MAX_TRACE_ENTRIES {
        return Err("input exceeds architecture or trace bounds".into());
    }
    if raw_tables.architectures.len() > MAX_ARCHITECTURES || raw_tables.architectures.values().any(|t| t.len() > MAX_TABLE_ENTRIES) {
        return Err("syscall table exceeds bounds".into());
    }
    if !valid_architecture(&trace.architecture) { return Err(format!("invalid architecture identifier {}", trace.architecture)); }
    let mut tables = BTreeMap::<String, BTreeMap<u32, String>>::new();
    for (arch, entries) in raw_tables.architectures {
        if !valid_architecture(&arch) { return Err(format!("invalid architecture identifier {arch}")); }
        let mut normalized = BTreeMap::new();
        for (number, name) in entries {
            let n = number.parse::<u32>().map_err(|_| format!("invalid syscall number key {number:?} for {arch}"))?;
            if number != n.to_string() { return Err(format!("syscall number key {number:?} is not canonical for {arch}")); }
            if name.is_empty() || name.len() > 128 { return Err(format!("invalid syscall name for {arch} number {n}")); }
            normalized.insert(n, name);
        }
        tables.insert(arch, normalized);
    }
    let observed: BTreeSet<u32> = trace.syscalls.into_iter().collect();
    let mut seen_arches = BTreeSet::new();
    let mut analyses = Vec::new();
    for arch in policy.architectures {
        if !valid_architecture(&arch.architecture) { return Err(format!("invalid architecture identifier {}", arch.architecture)); }
        if !seen_arches.insert(arch.architecture.clone()) { return Err(format!("duplicate architecture {}", arch.architecture)); }
        let table = tables.get(&arch.architecture).ok_or_else(|| format!("missing table for {}", arch.architecture))?;
        let allowed: BTreeSet<u32> = arch.allowed.into_iter().collect();
        let denied: BTreeSet<u32> = arch.denied.into_iter().collect();
        if !allowed.is_disjoint(&denied) { return Err(format!("{} has syscall numbers both allowed and denied", arch.architecture)); }
        let applicable = if trace.architecture == arch.architecture { &observed } else { &BTreeSet::new() };
        let resolve = |n: &u32| Syscall { number: *n, name: table.get(n).cloned().unwrap_or_else(|| format!("unknown_{n}")) };
        let known_allowed: BTreeSet<u32> = allowed.iter().filter(|n| table.contains_key(n)).copied().collect();
        let covered = known_allowed.intersection(applicable).count();
        let unobserved_allowed = known_allowed.difference(applicable).map(resolve).collect();
        let observed_but_denied = applicable.intersection(&denied).map(resolve).collect();
        let unknown_policy_numbers = allowed.union(&denied).filter(|n| !table.contains_key(n)).copied().collect();
        let unknown_observed_numbers = applicable.iter().filter(|n| !table.contains_key(n)).copied().collect();
        analyses.push(Analysis { architecture: arch.architecture, policy_allowed_count: allowed.len(), policy_denied_count: denied.len(), observed_count: applicable.len(), covered_count: covered, unobserved_allowed, observed_but_denied, unknown_policy_numbers, unknown_observed_numbers });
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
    fn numeric_table_normalization_rejects_aliases() {
        let raw: Tables = serde_json::from_str(r#"{"schema_version":1,"architectures":{"x86_64":{"00":"read"}}}"#).unwrap();
        let mut tables = BTreeMap::<String, BTreeMap<u32, String>>::new();
        for (arch, entries) in raw.architectures {
            let mut normalized = BTreeMap::new();
            for (number, name) in entries {
                let n = number.parse::<u32>().unwrap();
                assert_eq!(number, n.to_string());
                normalized.insert(n, name);
            }
            tables.insert(arch, normalized);
        }
        assert!(tables.is_empty());
    }

    #[test]
    fn architecture_identifiers_are_explicit_and_bounded() {
        assert!(valid_architecture("x86_64"));
        assert!(valid_architecture("aarch64"));
        assert!(!valid_architecture(""));
        assert!(!valid_architecture("x86/64"));
        assert!(!valid_architecture(&"a".repeat(33)));
    }
}
