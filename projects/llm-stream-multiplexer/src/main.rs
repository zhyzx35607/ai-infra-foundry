use llm_stream_multiplexer::{Backpressure, Event, Multiplexer};
use serde::Deserialize;
use std::io::{self, BufRead};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Input {
    Open { request_id: String },
    Event { event: Event },
    Cancel { request_id: String },
    Fail { request_id: String, message: String },
    Drain { count: usize },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("run") {
        return Err("usage: llm-stream-multiplexer run [--seed N] [--capacity N] [--backpressure reject|fail-request]".into());
    }
    let mut seed = 7_u64;
    let mut capacity = 2_usize;
    let mut backpressure = String::from("reject");
    while let Some(option) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {option}"))?;
        match option.as_str() {
            "--seed" => seed = value.parse()?,
            "--capacity" => capacity = value.parse()?,
            "--backpressure" => backpressure = value,
            _ => return Err(format!("unknown option {option}").into()),
        }
    }
    // Seed is emitted for reproducibility. The harness applies input records in order.
    let policy = match backpressure.as_str() {
        "reject" => Backpressure::Reject,
        "fail-request" => Backpressure::FailRequest,
        _ => return Err("backpressure must be reject or fail-request".into()),
    };
    let mut mux = Multiplexer::new(capacity, policy)?;
    for (line_number, line) in io::stdin().lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let input: Input = serde_json::from_str(&line)
            .map_err(|error| format!("line {}: {error}", line_number + 1))?;
        let mut record = serde_json::json!({"seed": seed, "line": line_number + 1});
        match input {
            Input::Open { request_id } => {
                mux.open(request_id)?;
                record["result"] = serde_json::json!("opened");
            }
            Input::Event { event } => match mux.submit(event) {
                Ok(()) => record["result"] = serde_json::json!("accepted"),
                Err(error) => record["error"] = serde_json::json!(error.to_string()),
            },
            Input::Cancel { request_id } => match mux.cancel(&request_id) {
                Ok(()) => record["result"] = serde_json::json!("cancelled"),
                Err(error) => record["error"] = serde_json::json!(error.to_string()),
            },
            Input::Fail {
                request_id,
                message,
            } => match mux.fail(&request_id, message) {
                Ok(()) => record["result"] = serde_json::json!("failed"),
                Err(error) => record["error"] = serde_json::json!(error.to_string()),
            },
            Input::Drain { count } => {
                let events: Vec<Event> = (0..count).filter_map(|_| mux.pop_fair()).collect();
                record["events"] = serde_json::to_value(events)?;
            }
        }
        println!("{}", serde_json::to_string(&record)?);
    }
    Ok(())
}
