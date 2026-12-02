use std::io::{self, BufRead, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut out = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() { continue; }
        let plan = kafka_rebalance_planner::plan_jsonl_line(&args, &line)?;
        writeln!(out, "{}", serde_json::to_string(&plan)?)?;
    }
    Ok(())
}
