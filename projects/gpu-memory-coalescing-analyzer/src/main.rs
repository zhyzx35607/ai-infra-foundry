use gpu_memory_coalescing_analyzer::Workload;
use std::io::{self, BufRead};

fn main() {
    for (line_number, line) in io::stdin().lock().lines().enumerate() {
        let result = line.map_err(|error| error.to_string()).and_then(|line| {
            let workload: Workload = serde_json::from_str(&line)
                .map_err(|error| format!("invalid JSON on line {}: {error}", line_number + 1))?;
            serde_json::to_string(&workload.analyze()?).map_err(|error| error.to_string())
        });
        match result {
            Ok(output) => println!("{output}"),
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(2);
            }
        }
    }
}
