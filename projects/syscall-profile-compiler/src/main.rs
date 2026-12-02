use std::{env, fs, process};
use syscall_profile_compiler::{
    compare, compile, parse_trace, profile, Architecture, MAX_EVENTS, MAX_INPUT_BYTES,
};

fn usage() -> ! {
    eprintln!("usage: syscall-profile-compiler <profile FILE|compare LEFT RIGHT|compile FILE [--arch ARCH] [--max-input-bytes N] [--max-insns N]> (legacy policy mode: --policy FILE [--trace JSONL] [--replay])");
    process::exit(2)
}
fn read_profile(path: &str, max_bytes: usize) -> Result<syscall_profile_compiler::Profile, String> {
    let input = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let (events, diag) = parse_trace(&input, max_bytes, MAX_EVENTS)?;
    Ok(profile(&events, diag))
}
fn profile_commands(args: Vec<String>) -> Result<String, String> {
    let mut it = args.into_iter();
    let Some(command) = it.next() else { usage() };
    let Some(path) = it.next() else { usage() };
    let (mut arch, mut max_bytes, mut max_insns) =
        (Architecture::X86_64, MAX_INPUT_BYTES, 4096usize);
    let mut other = None;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--arch" => {
                arch = it
                    .next()
                    .and_then(|v| Architecture::parse(&v))
                    .unwrap_or_else(|| usage())
            }
            "--max-input-bytes" => {
                max_bytes = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| usage())
            }
            "--max-insns" => {
                max_insns = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| usage())
            }
            _ if !a.starts_with('-') && other.is_none() => other = Some(a),
            _ => usage(),
        }
    }
    let value = match command.as_str() {
        "profile" => {
            serde_json::to_value(read_profile(&path, max_bytes)?).map_err(|e| e.to_string())?
        }
        "compile" => {
            serde_json::to_value(compile(&read_profile(&path, max_bytes)?, arch, max_insns)?)
                .map_err(|e| e.to_string())?
        }
        "compare" => {
            let other = other.ok_or_else(|| "compare requires two trace files".to_owned())?;
            compare(
                &read_profile(&path, max_bytes)?,
                &read_profile(&other, max_bytes)?,
            )
        }
        _ => usage(),
    };
    serde_json::to_string_pretty(&value).map_err(|e| e.to_string())
}
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = if args
        .first()
        .is_some_and(|a| matches!(a.as_str(), "profile" | "compare" | "compile"))
    {
        profile_commands(args)
    } else {
        // Preserve the established ordered-policy minimizer interface.
        legacy(args)
    };
    match result {
        Ok(output) => println!("{output}"),
        Err(error) => {
            eprintln!("error: {error}");
            process::exit(2);
        }
    }
}
fn legacy(args: Vec<String>) -> Result<String, String> {
    use std::fs::File;
    use std::io::{self, BufReader};
    use syscall_profile_compiler::minimizer::{
        evaluate, minimize, parse_policy, parse_trace, Decision,
    };
    let same = |a: &Decision, b: &Decision| {
        matches!(
            (a, b),
            (Decision::Allow { .. }, Decision::Allow { .. })
                | (Decision::Deny { .. }, Decision::Deny { .. })
                | (Decision::Unmatched { .. }, Decision::Unmatched { .. })
        )
    };
    let mut it = args.into_iter();
    let mut policy_path = None;
    let mut trace_path = None;
    let mut replay = false;
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--policy" => policy_path = it.next(),
            "--trace" => trace_path = it.next(),
            "--replay" => replay = true,
            "--help" | "-h" => usage(),
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    let policy_path = policy_path.ok_or_else(|| "missing --policy FILE".to_owned())?;
    let input = parse_policy(File::open(policy_path).map_err(|e| e.to_string())?)?;
    let trace = match trace_path {
        Some(p) if p == "-" => parse_trace(BufReader::new(io::stdin().lock()))?,
        Some(p) => parse_trace(BufReader::new(File::open(p).map_err(|e| e.to_string())?))?,
        None => Vec::new(),
    };
    let compiled = minimize(input.clone())?;
    let mut corpus: Vec<(String, Vec<u64>)> = trace
        .iter()
        .map(|r| (r.syscall.clone(), r.args.clone()))
        .collect();
    if replay {
        for policy in [&input, &compiled.policy] {
            for rule in &policy.rules {
                for predicate in &rule.predicates {
                    let mut args = vec![0; 6];
                    match *predicate {
                        syscall_profile_compiler::minimizer::Predicate::Eq { arg, value } => {
                            args[arg as usize] = value
                        }
                        syscall_profile_compiler::minimizer::Predicate::MaskedEq {
                            arg,
                            mask,
                            value,
                        } => {
                            args[arg as usize] = value;
                            if mask != u64::MAX {
                                args[arg as usize] |= !mask & mask.wrapping_add(1);
                            }
                        }
                        syscall_profile_compiler::minimizer::Predicate::Range { arg, min, max } => {
                            args[arg as usize] = min;
                            let mut upper = vec![0; 6];
                            upper[arg as usize] = max;
                            corpus.push((rule.syscall.clone(), upper));
                        }
                    }
                    corpus.push((rule.syscall.clone(), args));
                }
                corpus.push((rule.syscall.clone(), vec![0; 6]));
            }
        }
        for (i, (syscall, args)) in corpus.iter().enumerate() {
            let before = evaluate(&input, syscall, args)?;
            let after = evaluate(&compiled.policy, syscall, args)?;
            if !same(&before, &after) {
                return Err(format!(
                    "trace replay mismatch at corpus item {i}: {before:?} != {after:?}"
                ));
            }
        }
    }
    let report = serde_json::json!({"policy":compiled.policy,"metrics":{"original_rules":compiled.original_rule_count,"normalized_rules":compiled.normalized_rule_count,"removed_rules":compiled.removed_rule_count,"reduction_percent":compiled.reduction_percent},"provenance":compiled.provenance,"replay":if replay{Some(serde_json::json!({"corpus_cases_compared":corpus.len(),"trace_records":trace.len(),"equivalent":true}))}else{None}});
    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())
}
