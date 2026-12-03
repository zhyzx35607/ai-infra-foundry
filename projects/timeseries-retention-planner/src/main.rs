use std::io::{self, Read};
use timeseries_retention_planner::{compare, plan, Scenario};

const MAX_INPUT: usize = 1_048_576;

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Request {
    Single(Scenario),
    Comparison(ComparisonRequest),
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ComparisonRequest {
    scenarios: Vec<Scenario>,
}

fn main() {
    let result = run();
    match result {
        Ok(json) => println!("{json}"),
        Err(error) => {
            eprintln!("{}", serde_json::json!({ "error": error }));
            std::process::exit(2);
        }
    }
}

fn run() -> Result<String, String> {
    let mut input = Vec::new();
    io::stdin()
        .take((MAX_INPUT + 1) as u64)
        .read_to_end(&mut input)
        .map_err(|e| e.to_string())?;
    if input.len() > MAX_INPUT {
        return Err("input exceeds 1 MiB limit".into());
    }
    let request: Request =
        serde_json::from_slice(&input).map_err(|e| format!("invalid JSON: {e}"))?;
    let result = match request {
        Request::Single(scenario) => {
            serde_json::to_value(plan(&scenario).map_err(|error| error.to_string())?)
        }
        Request::Comparison(request) => {
            serde_json::to_value(compare(&request.scenarios).map_err(|error| error.to_string())?)
        }
    };
    serde_json::to_string_pretty(&result.map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}
