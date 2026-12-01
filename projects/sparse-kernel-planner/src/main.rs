use serde::Serialize;
use sparse_kernel_planner::{Plan, Workload};
use std::io::{self, BufRead};

#[derive(Serialize)]
struct CaseReport { plan: Plan }
#[derive(Serialize)]
struct Summary { cases: usize, feasible_cases: usize, infeasible_cases: usize, estimated_total_ns: u128 }
#[derive(Serialize)]
struct Report { cases: Vec<CaseReport>, summary: Summary }

fn main() {
    if let Err(error) = replay(io::stdin().lock(), io::stdout().lock()) {
        eprintln!("sparse-kernel-planner: {error}");
        std::process::exit(2);
    }
}

fn replay<R: BufRead, W: io::Write>(reader: R, mut writer: W) -> Result<(), String> {
    let mut cases = Vec::new();
    let mut feasible_cases = 0;
    let mut total_ns: u128 = 0;
    for (line_index, line) in reader.lines().enumerate() {
        let line = line.map_err(|error| error.to_string())?;
        if line.trim().is_empty() { continue; }
        let workload: Workload = serde_json::from_str(&line).map_err(|error| format!("line {}: {error}", line_index + 1))?;
        let plan = workload.plan().map_err(|error| format!("line {} ({}): {error}", line_index + 1, workload.id))?;
        if plan.selected.is_some() {
            feasible_cases += 1;
            total_ns += plan.candidates.iter().filter_map(|candidate| candidate.estimated_ns).min().unwrap_or(0) as u128;
        }
        cases.push(CaseReport { plan });
    }
    let count = cases.len();
    serde_json::to_writer(&mut writer, &Report { cases, summary: Summary { cases: count, feasible_cases, infeasible_cases: count - feasible_cases, estimated_total_ns: total_ns } }).map_err(|error| error.to_string())?;
    writeln!(writer).map_err(|error| error.to_string())?;
    Ok(())
}
