use jsonpath_stream_engine::{compile, evaluate, CompiledQuery, Limits};
use serde_json::{json, Value};
use std::io::{self, BufRead};

fn main() {
    if let Err(error) = run() {
        eprintln!("{}", json!({"version":1,"error":error.to_string()}));
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let command = args
        .next()
        .ok_or("usage: jsonpath-stream-engine <compile|eval|bench> ...")?;
    match command.as_str() {
        "compile" => {
            let source = args.next().ok_or("usage: ... compile PATH")?;
            let query = compile(&source)?;
            println!(
                "{}",
                serde_json::to_string(&json!({"version":1,"query":query}))?
            );
        }
        "eval" => {
            let source = args.next().ok_or("usage: ... eval PATH [--stats] [--max-depth N] [--max-matches N] [--max-input-bytes N]")?;
            let query = compile(&source)?;
            let mut limits = Limits::default();
            let mut show_stats = false;
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--stats" => show_stats = true,
                    "--max-depth" => {
                        limits.max_depth = args.next().ok_or("missing depth")?.parse()?
                    }
                    "--max-matches" => {
                        limits.max_matches = args.next().ok_or("missing matches")?.parse()?
                    }
                    "--max-input-bytes" => {
                        limits.max_input_bytes = args.next().ok_or("missing byte limit")?.parse()?
                    }
                    _ => return Err(format!("unknown option {flag}").into()),
                }
            }
            for line in io::stdin().lock().lines() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                let (values, stats) = evaluate(line.as_bytes(), &query, &limits)?;
                let mut record = json!({"version":1,"results":values});
                if show_stats {
                    record["stats"] = serde_json::to_value(stats)?;
                }
                println!("{}", record);
            }
        }
        "bench" => benchmark()?,
        _ => return Err(format!("unknown command {command}").into()),
    }
    Ok(())
}

fn benchmark() -> Result<(), Box<dyn std::error::Error>> {
    use std::time::Instant;
    let query = compile("$.records[*][?(@.active == true)].score")?;
    let mut records = Vec::new();
    for i in 0..10_000 {
        records.push(json!({"active":i%3==0,"score":i,"meta":{"group":i%17}}));
    }
    let doc = json!({"records":records});
    let input = serde_json::to_vec(&doc)?;
    let start = Instant::now();
    let (streamed, stats) = evaluate(input.as_slice(), &query, &Limits::default())?;
    let streaming_us = start.elapsed().as_micros();
    let tree_query = compile("$.records[*][?(@.active == true)].score")?;
    let start = Instant::now();
    let expected = evaluate_tree(&doc, &tree_query);
    let tree_us = start.elapsed().as_micros();
    if streamed != expected {
        return Err("benchmark evaluator mismatch".into());
    }
    println!(
        "{}",
        json!({"version":1,"records":10000,"matches":streamed.len(),"streaming_us":streaming_us,"tree_us":tree_us,"input_bytes":stats.input_bytes,"identical":true})
    );
    Ok(())
}

fn evaluate_tree(root: &Value, q: &CompiledQuery) -> Vec<Value> {
    // The reference traverses the already materialized serde_json tree.
    let mut current = vec![root];
    for step in &q.steps {
        let mut next = Vec::new();
        for node in current {
            match step {
                jsonpath_stream_engine::Step::Field { name } => {
                    if let Some(v) = node.get(name) {
                        next.push(v)
                    }
                }
                jsonpath_stream_engine::Step::Index { index } => {
                    if let Some(v) = node.get(*index) {
                        next.push(v)
                    }
                }
                jsonpath_stream_engine::Step::Wildcard => match node {
                    Value::Array(a) => next.extend(a.iter()),
                    Value::Object(o) => next.extend(o.values()),
                    _ => {}
                },
                jsonpath_stream_engine::Step::Filter { predicate } => match node {
                    Value::Array(a) => {
                        next.extend(a.iter().filter(|v| tree_predicate(v, predicate)))
                    }
                    Value::Object(o) => {
                        next.extend(o.values().filter(|v| tree_predicate(v, predicate)))
                    }
                    _ => {}
                },
                jsonpath_stream_engine::Step::Slice { start, end, step } => {
                    if let Value::Array(a) = node {
                        let n = a.len() as isize;
                        let norm = |x: isize| if x < 0 { (n + x).max(0) } else { x.min(n) };
                        let mut i = start.map(norm).unwrap_or(if *step > 0 { 0 } else { n - 1 });
                        let stop = end.map(norm).unwrap_or(if *step > 0 { n } else { -1 });
                        while if *step > 0 { i < stop } else { i > stop } {
                            if i >= 0 && i < n {
                                next.push(&a[i as usize]);
                            }
                            i += step;
                        }
                    }
                }
                jsonpath_stream_engine::Step::RecursiveField { name } => {
                    tree_recursive(node, name.as_deref(), &mut next)
                }
            }
        }
        current = next;
    }
    current.into_iter().cloned().collect()
}
fn tree_recursive<'a>(v: &'a Value, name: Option<&str>, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                if name.map(|n| n == k).unwrap_or(true) {
                    out.push(x)
                }
                tree_recursive(x, name, out)
            }
        }
        Value::Array(a) => {
            for x in a {
                tree_recursive(x, name, out)
            }
        }
        _ => {}
    }
}
fn tree_predicate(v: &Value, p: &jsonpath_stream_engine::Predicate) -> bool {
    use jsonpath_stream_engine::{CompareOp, Predicate};
    let (path, op, value) = match p {
        Predicate::Compare {
            path,
            operator,
            value,
        } => (path, Some(*operator), Some(value)),
        Predicate::Exists { path } => (path, None, None),
    };
    let actual = path.iter().try_fold(v, |at, k| at.get(k));
    match (actual, op, value) {
        (Some(_), None, None) => true,
        (Some(a), Some(op), Some(b)) => match op {
            CompareOp::Eq => a == b,
            CompareOp::Ne => a != b,
            CompareOp::Lt => a
                .as_f64()
                .zip(b.as_f64())
                .map(|(x, y)| x < y)
                .unwrap_or(false),
            CompareOp::Le => a
                .as_f64()
                .zip(b.as_f64())
                .map(|(x, y)| x <= y)
                .unwrap_or(false),
            CompareOp::Gt => a
                .as_f64()
                .zip(b.as_f64())
                .map(|(x, y)| x > y)
                .unwrap_or(false),
            CompareOp::Ge => a
                .as_f64()
                .zip(b.as_f64())
                .map(|(x, y)| x >= y)
                .unwrap_or(false),
        },
        _ => false,
    }
}
