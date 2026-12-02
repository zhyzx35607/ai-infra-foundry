use sparse_attention_sim::PlanRequest;
use std::io::{self, BufRead};

fn main() {
    let stdin = io::stdin();
    for (line_number, line) in stdin.lock().lines().enumerate() {
        let result = line
            .map_err(|error| error.to_string())
            .and_then(|line| serde_json::from_str::<PlanRequest>(&line).map_err(|error| error.to_string()))
            .and_then(|request| request.run().map_err(|error| error.to_string()));
        match result {
            Ok(plan) => println!("{}", serde_json::to_string(&plan).expect("plan serialization is infallible")),
            Err(error) => {
                let value = serde_json::json!({"line": line_number + 1, "error": error});
                println!("{value}");
            }
        }
    }
}
