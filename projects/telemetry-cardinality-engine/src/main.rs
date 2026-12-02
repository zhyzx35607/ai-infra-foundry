use serde::Deserialize;
use serde_json::json;
use std::io::{self, BufRead};
use telemetry_cardinality_engine::{Config, Engine, OverflowPolicy, Sample};

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Input {
    Configure { #[serde(default = "default_max")] max_series: usize, #[serde(default = "default_retention")] retention: u64, #[serde(default = "default_policy")] overflow: OverflowPolicy },
    Sample(Sample),
    Report,
}
fn default_max() -> usize { 10_000 }
fn default_retention() -> u64 { 300 }
fn default_policy() -> OverflowPolicy { OverflowPolicy::Reject }
fn main() {
    let stdin = io::stdin();
    let mut engine = Engine::new(Config::default());
    for (line_no, line) in stdin.lock().lines().enumerate() {
        let output = match line {
            Err(error) => json!({"error": error.to_string()}),
            Ok(line) => match serde_json::from_str::<Input>(&line) {
                Err(error) => json!({"error": format!("line {}: {error}", line_no + 1)}),
                Ok(Input::Configure { max_series, retention, overflow }) => {
                    engine = Engine::new(Config { max_series, retention, overflow, ..Config::default() });
                    json!({"configured": true, "max_series": max_series, "retention": retention})
                }
                Ok(Input::Sample(sample)) => serde_json::to_value(engine.observe(sample)).unwrap_or_else(|e| json!({"error": e.to_string()})),
                Ok(Input::Report) => serde_json::to_value(engine.report()).unwrap_or_else(|e| json!({"error": e.to_string()})),
            },
        };
        println!("{output}");
    }
}
