use grpc_metadata_router::{route, SimulationInput};
use std::io::{self, BufRead};

fn main() {
    for (line_number, line) in io::stdin().lock().lines().enumerate() {
        let result = line.map_err(|e| e.to_string()).and_then(|line| {
            serde_json::from_str::<SimulationInput>(&line).map_err(|e| e.to_string())
        });
        let output = match result {
            Ok(input) => serde_json::to_string(&route(&input)).expect("decision serializes"),
            Err(error) => serde_json::json!({"error": error, "line": line_number + 1}).to_string(),
        };
        println!("{output}");
    }
}
