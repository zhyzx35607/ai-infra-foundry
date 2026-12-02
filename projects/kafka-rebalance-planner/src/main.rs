use std::io::{self, BufRead, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let request: kafka_rebalance_planner::Request = serde_json::from_str(&line)?;
        let plans = kafka_rebalance_planner::plan(&request)?;
        writeln!(out, "{}", serde_json::to_string(&plans)?)?;
    }
    Ok(())
}
