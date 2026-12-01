use agent_firewall::{evaluate_trace, Policy, ToolCall};
use std::{env, fs, io::{self, BufRead}, process::ExitCode};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let policy_path = args.next();
    let trace_path = args.next();
    let budget = args.next().and_then(|v| v.parse::<u32>().ok()).unwrap_or(100);
    if args.next().is_some() || policy_path.is_none() || trace_path.is_none() {
        eprintln!("usage: agent-firewall POLICY.json TRACE.jsonl [CALL_BUDGET]");
        return ExitCode::from(2);
    }
    match run(policy_path.unwrap(), trace_path.unwrap(), budget) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => { eprintln!("agent-firewall: {error}"); ExitCode::from(2) }
    }
}

fn run(policy_path: String, trace_path: String, budget: u32) -> Result<(), Box<dyn std::error::Error>> {
    let policy: Policy = serde_json::from_slice(&fs::read(policy_path)?)?;
    let trace = fs::File::open(trace_path)?;
    let calls = io::BufReader::new(trace).lines().enumerate().map(|(index, line)| {
        let line = line?;
        serde_json::from_str::<ToolCall>(&line).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("line {}: {error}", index + 1)))
    }).collect::<Result<Vec<_>, _>>()?;
    let (decisions, metrics) = evaluate_trace(&policy, calls, budget);
    for (index, decision) in decisions.iter().enumerate() {
        println!("{}", serde_json::json!({"line": index + 1, "decision": decision}));
    }
    println!("{}", serde_json::json!({"metrics": metrics}));
    Ok(())
}
