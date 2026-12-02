use http_cache_policy_engine::{evaluate, Config, Exchange};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::{self, BufRead};

const MAX_LINE_BYTES: usize = 1_048_576;
const MAX_EXCHANGES: usize = 10_000;

fn headers(value: &Value, field: &str) -> Result<BTreeMap<String, String>, String> {
    let object = value
        .get(field)
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{field} must be a JSON object of string headers"))?;
    object
        .iter()
        .map(|(name, value)| {
            value
                .as_str()
                .map(|text| (name.clone(), text.to_owned()))
                .ok_or_else(|| format!("header {name} in {field} must be a string"))
        })
        .collect()
}

fn timestamp(value: &Value, field: &str) -> Result<i64, String> {
    value
        .get(field)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("{field} must be an integer Unix timestamp"))
}

fn parse_exchange(value: Value) -> Result<Exchange, String> {
    if !value.is_object() {
        return Err("each JSONL record must be an object".into());
    }
    Ok(Exchange {
        request_time: timestamp(&value, "request_time")?,
        response_time: timestamp(&value, "response_time")?,
        now: timestamp(&value, "now")?,
        request_headers: headers(&value, "request_headers")?,
        response_headers: headers(&value, "response_headers")?,
    })
}

fn decision_name(decision: impl std::fmt::Debug) -> String {
    format!("{decision:?}").to_ascii_lowercase()
}

fn run() -> Result<(), String> {
    let stdin = io::stdin();
    let mut counts = BTreeMap::<String, usize>::new();
    let mut total = 0usize;
    for (line_number, line) in stdin.lock().lines().enumerate() {
        let line_number = line_number + 1;
        let line = line.map_err(|error| format!("stdin read failed: {error}"))?;
        if line.len() > MAX_LINE_BYTES {
            return Err(format!("line {line_number} exceeds {MAX_LINE_BYTES} bytes"));
        }
        if line.trim().is_empty() {
            continue;
        }
        total += 1;
        if total > MAX_EXCHANGES {
            return Err(format!("input exceeds {MAX_EXCHANGES} exchanges"));
        }
        let value: Value = serde_json::from_str(&line)
            .map_err(|error| format!("line {line_number}: invalid JSON: {error}"))?;
        let exchange = parse_exchange(value)
            .map_err(|error| format!("line {line_number}: {error}"))?;
        let result = evaluate(&exchange, &Config::default());
        let decision = decision_name(&result.decision);
        *counts.entry(decision.clone()).or_default() += 1;
        println!(
            "{}",
            json!({
                "line": line_number,
                "decision": decision,
                "explanation": result.explanation,
                "freshness_lifetime": result.freshness_lifetime,
                "current_age": result.current_age
            })
        );
    }
    let counts: Map<String, Value> = counts
        .into_iter()
        .map(|(name, count)| (name, json!(count)))
        .collect();
    eprintln!("{}", json!({"type":"summary", "exchanges":total, "decisions":counts}));
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}
