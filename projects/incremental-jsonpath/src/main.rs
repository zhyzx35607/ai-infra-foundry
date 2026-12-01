use incremental_jsonpath::{evaluate_text, materializing_reference, parse, Limits};
use std::{
    env, fs,
    io::{self, Read},
    process,
    time::Instant,
};
fn main() {
    if let Err(e) = run() {
        eprintln!(
            "{}",
            serde_json::json!({"error":{"code":"CLI","message":e}})
        );
        process::exit(2)
    }
}
fn run() -> Result<(), String> {
    let mut a = env::args().skip(1);
    let cmd = a.next().ok_or(
        "usage: incremental-jsonpath query EXPR FILE [--mode values|spans] | benchmark [count]",
    )?;
    if cmd == "benchmark" {
        return benchmark(
            a.next()
                .unwrap_or_else(|| "10000".into())
                .parse()
                .map_err(|e: std::num::ParseIntError| e.to_string())?,
        );
    }
    if cmd != "query" {
        return Err("expected query or benchmark".into());
    }
    let expr = a.next().ok_or("missing expression")?;
    let file = a.next().ok_or("missing file")?;
    let mode = if a.next().as_deref() == Some("--mode") {
        a.next().unwrap_or_else(|| "values".into())
    } else {
        "values".into()
    };
    let ast = parse(&expr).map_err(|e| {
        serde_json::to_string(
            &serde_json::json!({"error":{"code":e.code,"message":e.message,"offset":e.offset}}),
        )
        .unwrap()
    })?;
    let mut input = String::new();
    if file == "-" {
        io::stdin()
            .read_to_string(&mut input)
            .map_err(|e| e.to_string())?;
    } else {
        input = fs::read_to_string(file).map_err(|e| e.to_string())?;
    }
    let limits = Limits::default();
    for (line_no, line) in input.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let found=evaluate_text(line,&ast,&limits).map_err(|e|serde_json::to_string(&serde_json::json!({"error":{"code":e.code,"message":e.message,"offset":e.offset,"line":line_no+1}})).unwrap())?;
        for m in found {
            if mode == "spans" {
                println!(
                    "{}",
                    serde_json::json!({"value":m.value,"start":m.start,"end":m.end})
                )
            } else {
                println!(
                    "{}",
                    serde_json::to_string(&m.value).map_err(|e| e.to_string())?
                )
            }
        }
    }
    Ok(())
}
fn benchmark(n: usize) -> Result<(), String> {
    let input = format!(
        "{{\"items\":[{}]}}",
        (0..n)
            .map(|i| format!("{{\"value\":{i}}}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let ast = parse("$.items[*]").map_err(|e| e.to_string())?;
    let limits = Limits {
        max_matches: n.max(1),
        max_input_bytes: input.len().max(1),
        ..Limits::default()
    };
    let start = Instant::now();
    let streamed = evaluate_text(&input, &ast, &limits).map_err(|e| e.to_string())?;
    let stream_us = start.elapsed().as_micros();
    let start = Instant::now();
    let materialized = materializing_reference(&input, &ast, &limits).map_err(|e| e.to_string())?;
    let materialized_us = start.elapsed().as_micros();
    println!(
        "{}",
        serde_json::json!({"count":n,"input_bytes":input.len(),"matches":streamed.len(),"streaming_micros":stream_us,"materializing_reference_micros":materialized_us,"results_equal":streamed.iter().map(|m|&m.value).eq(materialized.iter())})
    );
    Ok(())
}
