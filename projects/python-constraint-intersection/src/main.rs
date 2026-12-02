use python_constraint_intersection::{resolve, Environment, Requirement};
use serde::Deserialize;
use std::io::{self, BufRead};

#[derive(Deserialize)]
struct Manifest {
    environment: Environment,
    #[serde(default)]
    requirements: Vec<Requirement>,
}

fn main() {
    let mut failed = false;
    for (index, line) in io::stdin().lock().lines().enumerate() {
        let result = line
            .map_err(|error| error.to_string())
            .and_then(|text| serde_json::from_str::<Manifest>(&text).map_err(|error| error.to_string()));
        match result {
            Ok(manifest) => {
                let report = resolve(&manifest.requirements, &manifest.environment);
                failed |= !report.feasible;
                println!("{}", serde_json::to_string(&report).expect("report serializes"));
            }
            Err(error) => {
                failed = true;
                println!("{}", serde_json::json!({"line": index + 1, "error": error}));
            }
        }
    }
    if failed { std::process::exit(1); }
}
