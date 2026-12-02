use gpu_launch_occupancy_planner::{plan, PlanInput};
use std::io::{self, BufRead};

fn main() {
    for line in io::stdin().lock().lines() {
        let output = match line {
            Ok(line) if line.trim().is_empty() => continue,
            Ok(line) => match serde_json::from_str::<PlanInput>(&line) {
                Ok(input) => match plan(input) {
                    Ok(report) => serde_json::to_value(report).expect("serialize report"),
                    Err(error) => serde_json::json!({"error": error}),
                },
                Err(error) => serde_json::json!({"error": error.to_string()}),
            },
            Err(error) => serde_json::json!({"error": error.to_string()}),
        };
        println!("{}", output);
    }
}
