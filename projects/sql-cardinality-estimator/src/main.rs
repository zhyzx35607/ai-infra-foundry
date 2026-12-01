use serde::Deserialize;
use sql_cardinality_estimator::{estimate, parse, Catalog};
use std::{env, fs, process};
#[derive(Deserialize)]
struct Input {
    sql: String,
    statistics: Catalog,
}
fn run() -> Result<(), String> {
    let path = env::args()
        .nth(1)
        .ok_or("usage: sql-cardinality-estimator INPUT.json (or - for stdin)")?;
    let raw = if path == "-" {
        use std::io::Read;
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| e.to_string())?;
        s
    } else {
        fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?
    };
    let input: Input = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let q = parse(&input.sql)?;
    let e = estimate(&q, &input.statistics)?;
    println!("{}",serde_json::to_string(&serde_json::json!({"estimated_rows":e.rows,"confidence":e.confidence,"assumptions":e.assumptions,"diagnostics":e.diagnostics,"intermediate_relations":e.intermediate})).map_err(|e|e.to_string())?);
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2)
    }
}
