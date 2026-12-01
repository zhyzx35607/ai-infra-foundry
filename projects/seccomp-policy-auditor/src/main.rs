use seccomp_policy_auditor::{analyze, evaluate, parse, EvaluationInput, RawInsn};
use serde::{Deserialize, Serialize};
use std::io::{self, Read};

#[derive(Deserialize)]
struct Request {
    instructions: Vec<RawInsn>,
    #[serde(default)]
    evaluations: Vec<EvaluationInput>,
}

#[derive(Serialize)]
struct Report<'a> {
    instruction_count: usize,
    reachable: usize,
    unreachable: Vec<usize>,
    decisions: Vec<seccomp_policy_auditor::Decision>,
    diagnostics: Vec<&'a str>,
}

fn run() -> Result<(), String> {
    let mut source = String::new();
    io::stdin()
        .read_to_string(&mut source)
        .map_err(|e| e.to_string())?;
    let request: Request =
        serde_json::from_str(&source).map_err(|e| format!("invalid JSON: {e}"))?;
    let code =
        parse(&request.instructions).map_err(|d| format!("instruction {}: {}", d.pc, d.message))?;
    let unreachable = analyze(&code).map_err(|d| format!("instruction {}: {}", d.pc, d.message))?;
    let decisions = request
        .evaluations
        .iter()
        .map(|input| {
            evaluate(&code, input).map_err(|d| format!("instruction {}: {}", d.pc, d.message))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let report = Report {
        instruction_count: code.len(),
        reachable: code.len() - unreachable.len(),
        unreachable,
        decisions,
        diagnostics: Vec::new(),
    };
    println!(
        "{}",
        serde_json::to_string(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
