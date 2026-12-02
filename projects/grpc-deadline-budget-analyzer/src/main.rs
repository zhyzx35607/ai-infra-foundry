use grpc_deadline_budget_analyzer::{analyze, Event, DEFAULT_MAX_EVENTS};
use std::io::{self, BufRead};
use std::process::ExitCode;

fn run() -> Result<(), String> {
    let mut events = Vec::new();
    for (line_no, line) in io::stdin().lock().lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        events.push(
            serde_json::from_str::<Event>(&line)
                .map_err(|e| format!("line {}: {e}", line_no + 1))?,
        );
    }
    let summary = analyze(&events, DEFAULT_MAX_EVENTS, 32);
    println!(
        "{}",
        serde_json::to_string(&summary).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
