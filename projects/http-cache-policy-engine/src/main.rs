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

fn increment(counts: &mut BTreeMap<String, usize>, key: &str) {
    *counts.entry(key.to_owned()).or_default() += 1;
}

fn run() -> Result<(), String> {
    let stdin = io::stdin();
    let mut decisions = BTreeMap::from([
        ("bypass".to_owned(), 0usize),
        ("conditional_request".to_owned(), 0),
        ("fresh_hit".to_owned(), 0),
        ("origin_fetch".to_owned(), 0),
        ("stale_hit".to_owned(), 0),
    ]);
    let mut reasons = BTreeMap::<String, usize>::new();
    let mut results = Vec::new();
    let mut total = 0usize;
    let mut hits = 0usize;
    let mut revalidations = 0usize;
    let mut origin_fetches = 0usize;
    let mut stale_served = 0usize;

    for (index, line) in stdin.lock().lines().enumerate() {
        let line_number = index + 1;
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
        let exchange =
            parse_exchange(value).map_err(|error| format!("line {line_number}: {error}"))?;
        let result = evaluate(&exchange, &Config::default());

        increment(&mut decisions, result.decision);
        increment(&mut reasons, result.reason_code);
        match result.decision {
            "fresh_hit" => hits += 1,
            "stale_hit" => {
                hits += 1;
                stale_served += 1;
            }
            "conditional_request" => revalidations += 1,
            "origin_fetch" | "bypass" => origin_fetches += 1,
            _ => {
                return Err(format!(
                    "line {line_number}: engine returned an unknown decision"
                ))
            }
        }

        results.push(json!({
            "line": line_number,
            "decision": result.decision,
            "reason_code": result.reason_code,
            "explanation": result.explanation,
            "freshness_lifetime": result.freshness_lifetime,
            "current_age": result.current_age,
            "conditional_request": result.conditional_request.map(|request| json!({
                "header": request.header,
                "value": request.value,
            })),
            "diagnostics": result.diagnostics.into_iter().map(|item| json!({
                "field": item.field,
                "message": item.message,
            })).collect::<Vec<_>>(),
        }));
    }

    let decisions: Map<String, Value> = decisions
        .into_iter()
        .map(|(name, count)| (name, json!(count)))
        .collect();
    let reasons: Map<String, Value> = reasons
        .into_iter()
        .map(|(name, count)| (name, json!(count)))
        .collect();
    for result in results {
        println!("{result}");
    }
    println!(
        "{}",
        json!({
            "type": "summary",
            "exchanges": total,
            "hits": hits,
            "revalidations": revalidations,
            "origin_fetches": origin_fetches,
            "stale_responses_served": stale_served,
            "decisions": decisions,
            "reason_codes": reasons,
        })
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}
