use serde::Serialize;
use speculative_tree_budget_planner::{compare_budgets, plan, CompareRequest, PlanRequest};
use std::env;
use std::fs;
use std::io::{self, Read, Write};

#[derive(Serialize)]
#[serde(tag = "mode", content = "report", rename_all = "snake_case")]
enum Output {
    Plan(Box<speculative_tree_budget_planner::PlanReport>),
    Compare(Box<speculative_tree_budget_planner::BudgetComparisonReport>),
}

fn main() {
    if let Err(error) = run() {
        eprintln!("speculative-tree-budget-planner: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut arguments = env::args().skip(1);
    let mode = arguments.next().unwrap_or_else(|| "plan".to_owned());
    if mode == "--help" || mode == "-h" {
        print_help();
        return Ok(());
    }
    let input_path = arguments.next();
    if arguments.next().is_some() {
        return Err("expected at most one input path".to_owned());
    }
    let input = read_input(input_path.as_deref())?;
    let output = match mode.as_str() {
        "plan" => {
            let request: PlanRequest = serde_json::from_str(&input)
                .map_err(|error| format!("invalid plan request JSON: {error}"))?;
            Output::Plan(Box::new(
                plan(&request.workload, &request.hardware).map_err(|e| e.to_string())?,
            ))
        }
        "compare" => {
            let request: CompareRequest = serde_json::from_str(&input)
                .map_err(|error| format!("invalid comparison request JSON: {error}"))?;
            Output::Compare(Box::new(
                compare_budgets(&request.workload, &request.budgets)
                    .map_err(|error| error.to_string())?,
            ))
        }
        _ => return Err(format!("unknown mode {mode:?}, expected plan or compare")),
    };
    let stdout = io::stdout();
    let mut writer = stdout.lock();
    serde_json::to_writer_pretty(&mut writer, &output).map_err(|error| error.to_string())?;
    writeln!(writer).map_err(|error| error.to_string())?;
    Ok(())
}

fn read_input(path: Option<&str>) -> Result<String, String> {
    match path {
        Some(path) if path != "-" => {
            fs::read_to_string(path).map_err(|error| format!("cannot read {path:?}: {error}"))
        }
        _ => {
            let mut input = String::new();
            io::stdin()
                .read_to_string(&mut input)
                .map_err(|error| format!("cannot read stdin: {error}"))?;
            Ok(input)
        }
    }
}

fn print_help() {
    println!(
        "Usage: speculative-tree-budget-planner [plan|compare] [INPUT.json|-]\n\
         Reads JSON from INPUT.json or stdin and writes a deterministic JSON report.\n\
         Plan input: {{\"workload\": ..., \"hardware\": ...}}\n\
         Compare input: {{\"workload\": ..., \"budgets\": [{{\"name\": ..., \"hardware\": ...}}]}}"
    );
}
