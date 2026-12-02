use serde::Deserialize;
use std::io::{self, BufRead};
use streaming_jsonpath_engine::{evaluate, Limits, Outcome};

#[derive(Deserialize)]
struct Request {
    query: String,
    json: String,
    #[serde(default)]
    limits: Option<LimitsIn>,
}
#[derive(Deserialize)]
struct LimitsIn {
    max_input_bytes: Option<usize>,
    max_depth: Option<usize>,
    max_results: Option<usize>,
    max_query_bytes: Option<usize>,
    max_query_steps: Option<usize>,
}

fn main() {
    for line in io::stdin().lock().lines() {
        let output = match line {
            Ok(line) => match serde_json::from_str::<Request>(&line) {
                Ok(req) => {
                    let defaults = Limits::default();
                    let l = req.limits.unwrap_or(LimitsIn {
                        max_input_bytes: None,
                        max_depth: None,
                        max_results: None,
                        max_query_bytes: None,
                        max_query_steps: None,
                    });
                    let limits = Limits {
                        max_input_bytes: l.max_input_bytes.unwrap_or(defaults.max_input_bytes),
                        max_depth: l.max_depth.unwrap_or(defaults.max_depth),
                        max_results: l.max_results.unwrap_or(defaults.max_results),
                        max_query_bytes: l.max_query_bytes.unwrap_or(defaults.max_query_bytes),
                        max_query_steps: l.max_query_steps.unwrap_or(defaults.max_query_steps),
                    };
                    evaluate(req.json.as_bytes(), &req.query, &limits)
                }
                Err(e) => Outcome::Error {
                    error: streaming_jsonpath_engine::EngineError {
                        code: "invalid_request".into(),
                        message: e.to_string(),
                        start: None,
                        end: None,
                        line: None,
                        column: None,
                    },
                },
            },
            Err(e) => Outcome::Error {
                error: streaming_jsonpath_engine::EngineError {
                    code: "input_error".into(),
                    message: e.to_string(),
                    start: None,
                    end: None,
                    line: None,
                    column: None,
                },
            },
        };
        println!(
            "{}",
            serde_json::to_string(&output).expect("serializing outcome")
        );
    }
}
