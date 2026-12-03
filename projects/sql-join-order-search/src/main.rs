use serde::Deserialize;
use sql_join_order_search::{optimize, parse_sql, SearchConfig, TableStats};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, Read};

#[derive(Deserialize)]
struct Request {
    sql: String,
    tables: BTreeMap<String, TableStats>,
    #[serde(default)]
    search: SearchConfig,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let input = if let Some(path) = args.next() {
        if args.next().is_some() {
            return Err("provide at most one JSON input path".into());
        }
        fs::read_to_string(path)?
    } else {
        let mut input = String::new();
        io::stdin().read_to_string(&mut input)?;
        input
    };
    let request: Request = serde_json::from_str(&input)?;
    let query = parse_sql(&request.sql)?;
    let plan = optimize(&query, &request.tables, &request.search)?;
    println!("{}", serde_json::to_string_pretty(&plan)?);
    Ok(())
}
