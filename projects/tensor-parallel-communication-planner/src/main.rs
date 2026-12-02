use std::{
    io::{self, Read},
    process::ExitCode,
};

fn main() -> ExitCode {
    let mut input = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut input) {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    match tensor_parallel_communication_planner::plan_json(&input) {
        Ok(report) => {
            println!(
                "{}",
                serde_json::to_string(&report).expect("serialize report")
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
