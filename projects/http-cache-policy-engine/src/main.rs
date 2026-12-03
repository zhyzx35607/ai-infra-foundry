use http_cache_policy_engine::{
    evaluate, evaluate_revalidation, Config, Exchange, RevalidationOutcome,
};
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

fn parse_exchange(value: Value) -> Result<(Exchange, Option<u16>), String> {
    if !value.is_object() {
        return Err("each JSONL record must be an object".into());
    }
    let revalidation_status = value
        .get("revalidation_status")
        .map(|status| {
            status
                .as_u64()
                .filter(|status| (100..=599).contains(status))
                .and_then(|status| u16::try_from(status).ok())
                .ok_or_else(|| {
                    "revalidation_status must be an HTTP status from 100 to 599".to_owned()
                })
        })
        .transpose()?;
    Ok((
        Exchange {
            request_time: timestamp(&value, "request_time")?,
            response_time: timestamp(&value, "response_time")?,
            now: timestamp(&value, "now")?,
            request_headers: headers(&value, "request_headers")?,
            response_headers: headers(&value, "response_headers")?,
        },
        revalidation_status,
    ))
}

fn increment(counts: &mut BTreeMap<String, usize>, key: &str) {
    *counts.entry(key.to_owned()).or_default() += 1;
}

fn revalidation_outcome_name(outcome: RevalidationOutcome) -> &'static str {
    match outcome {
        RevalidationOutcome::NotModified => "not_modified",
        RevalidationOutcome::Modified => "modified",
        RevalidationOutcome::Failure => "failure",
    }
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    line: &mut Vec<u8>,
    line_number: usize,
) -> io::Result<bool> {
    line.clear();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(!line.is_empty());
        }
        if let Some(newline) = available.iter().position(|byte| *byte == b'\n') {
            if line.len().saturating_add(newline) > MAX_LINE_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("line {line_number} exceeds {MAX_LINE_BYTES} bytes"),
                ));
            }
            line.extend_from_slice(&available[..newline]);
            reader.consume(newline + 1);
            return Ok(true);
        }
        let count = available.len();
        if line.len().saturating_add(count) > MAX_LINE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("line {line_number} exceeds {MAX_LINE_BYTES} bytes"),
            ));
        }
        line.extend_from_slice(available);
        reader.consume(count);
    }
}

fn run() -> Result<(), String> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut line = Vec::new();
    let mut decisions = BTreeMap::from([
        ("bypass".to_owned(), 0usize),
        ("cache_miss".to_owned(), 0),
        ("conditional_request".to_owned(), 0),
        ("fresh_hit".to_owned(), 0),
        ("origin_fetch".to_owned(), 0),
        ("stale_hit".to_owned(), 0),
    ]);
    let mut reasons = BTreeMap::<String, usize>::new();
    let mut revalidation_outcomes = BTreeMap::from([
        ("failure".to_owned(), 0usize),
        ("modified".to_owned(), 0),
        ("not_modified".to_owned(), 0),
    ]);
    let mut revalidation_decisions = BTreeMap::<String, usize>::new();
    let mut results = Vec::new();
    let mut total = 0usize;
    let mut hits = 0usize;
    let mut revalidations = 0usize;
    let mut origin_fetches = 0usize;
    let mut stale_served = 0usize;
    let mut stale_after_failed_revalidation = 0usize;

    let mut line_number = 0usize;
    loop {
        let next_line = line_number + 1;
        if !read_bounded_line(&mut reader, &mut line, next_line)
            .map_err(|error| format!("stdin read failed: {error}"))?
        {
            break;
        }
        line_number = next_line;
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        total += 1;
        if total > MAX_EXCHANGES {
            return Err(format!("input exceeds {MAX_EXCHANGES} exchanges"));
        }
        let value: Value = serde_json::from_slice(&line)
            .map_err(|error| format!("line {line_number}: invalid JSON: {error}"))?;
        let (exchange, revalidation_status) =
            parse_exchange(value).map_err(|error| format!("line {line_number}: {error}"))?;
        let result = evaluate(&exchange, &Config::default());
        if revalidation_status.is_some() && result.decision != "conditional_request" {
            return Err(format!(
                "line {line_number}: revalidation_status requires a conditional_request decision"
            ));
        }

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
            "cache_miss" => {}
            _ => {
                return Err(format!(
                    "line {line_number}: engine returned an unknown decision"
                ))
            }
        }

        let revalidation = revalidation_status.map(|status| {
            let resolved = evaluate_revalidation(&exchange, &Config::default(), status);
            let outcome = revalidation_outcome_name(resolved.outcome);
            increment(&mut revalidation_outcomes, outcome);
            increment(&mut revalidation_decisions, resolved.decision);
            match resolved.decision {
                "fresh_hit" => hits += 1,
                "stale_hit" => {
                    hits += 1;
                    stale_served += 1;
                }
                _ => {}
            }
            if resolved.stale_served {
                stale_after_failed_revalidation += 1;
            }
            json!({
                "status": status,
                "outcome": outcome,
                "decision": resolved.decision,
                "reason_code": resolved.reason_code,
                "explanation": resolved.explanation,
                "stale_served": resolved.stale_served,
            })
        });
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
            "revalidation": revalidation,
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
    let revalidation_outcomes: Map<String, Value> = revalidation_outcomes
        .into_iter()
        .map(|(name, count)| (name, json!(count)))
        .collect();
    let revalidation_decisions: Map<String, Value> = revalidation_decisions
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
            "revalidation_outcomes": revalidation_outcomes,
            "revalidation_decisions": revalidation_decisions,
            "stale_responses_served_after_failed_revalidation": stale_after_failed_revalidation,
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
