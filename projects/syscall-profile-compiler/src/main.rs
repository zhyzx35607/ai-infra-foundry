use std::env;
use std::fs::File;
use std::io::{self, BufReader};
use syscall_profile_compiler::{evaluate, minimize, parse_policy, parse_trace, Decision};

fn same_outcome(left: &Decision, right: &Decision) -> bool {
    matches!(
        (left, right),
        (Decision::Allow { .. }, Decision::Allow { .. })
            | (Decision::Deny { .. }, Decision::Deny { .. })
            | (Decision::Unmatched { .. }, Decision::Unmatched { .. })
    )
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut policy_path = None;
    let mut trace_path = None;
    let mut replay = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--policy" => policy_path = args.next(),
            "--trace" => trace_path = args.next(),
            "--replay" => replay = true,
            "--help" | "-h" => {
                println!(
                    "Usage: syscall-profile-compiler --policy FILE [--trace JSONL] [--replay]"
                );
                return Ok(());
            }
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    let policy_path = policy_path.ok_or_else(|| "missing --policy FILE".to_owned())?;
    let input = parse_policy(File::open(policy_path).map_err(|e| e.to_string())?)?;
    let trace = match trace_path {
        Some(path) if path == "-" => parse_trace(BufReader::new(io::stdin().lock()))?,
        Some(path) => parse_trace(BufReader::new(File::open(path).map_err(|e| e.to_string())?))?,
        None => Vec::new(),
    };
    let compiled = minimize(input.clone())?;
    let mut report_count = 0;
    if replay {
        let mut corpus: Vec<(String, Vec<u64>)> = trace
            .iter()
            .map(|record| (record.syscall.clone(), record.args.clone()))
            .collect();
        for policy in [&input, &compiled.policy] {
            for rule in &policy.rules {
                for predicate in &rule.predicates {
                    let mut args = vec![0; 6];
                    match *predicate {
                        syscall_profile_compiler::Predicate::Eq { arg, value } => {
                            args[arg as usize] = value
                        }
                        syscall_profile_compiler::Predicate::MaskedEq { arg, mask, value } => {
                            args[arg as usize] = value;
                            if mask != u64::MAX {
                                args[arg as usize] |= !mask & mask.wrapping_add(1);
                            }
                        }
                        syscall_profile_compiler::Predicate::Range { arg, min, max } => {
                            args[arg as usize] = min;
                            corpus.push((rule.syscall.clone(), {
                                let mut upper = vec![0; 6];
                                upper[arg as usize] = max;
                                upper
                            }));
                        }
                    }
                    corpus.push((rule.syscall.clone(), args));
                }
                corpus.push((rule.syscall.clone(), vec![0; 6]));
            }
        }
        for (index, (syscall, args)) in corpus.iter().enumerate() {
            let before = evaluate(&input, syscall, args)?;
            let after = evaluate(&compiled.policy, syscall, args)?;
            if !same_outcome(&before, &after) {
                return Err(format!(
                    "trace replay mismatch at corpus item {index}: {before:?} != {after:?}"
                ));
            }
        }
        report_count = corpus.len();
    }
    let report = serde_json::json!({
        "policy": compiled.policy,
        "metrics": {"original_rules": compiled.original_rule_count, "normalized_rules": compiled.normalized_rule_count, "removed_rules": compiled.removed_rule_count, "reduction_percent": compiled.reduction_percent},
        "provenance": compiled.provenance,
        "replay": if replay { Some(serde_json::json!({"corpus_cases_compared": report_count, "trace_records": trace.len(), "equivalent": true})) } else { None },
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}
