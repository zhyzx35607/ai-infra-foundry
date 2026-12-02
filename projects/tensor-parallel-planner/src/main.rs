use std::io::{self, BufRead, Write};
use tensor_parallel_planner::Request;

fn main() {
    if let Err(error) = run(io::stdin().lock(), io::stdout().lock()) {
        eprintln!("tensor-parallel-planner: {error}");
        std::process::exit(2);
    }
}
fn run<R: BufRead, W: Write>(reader: R, mut writer: W) -> Result<(), String> {
    let mut plans = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() { continue; }
        let request: Request = serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", index + 1))?;
        plans.push(request.plan().map_err(|e| format!("line {}: {e}", index + 1))?);
    }
    serde_json::to_writer(&mut writer, &plans).map_err(|e| e.to_string())?;
    writeln!(writer).map_err(|e| e.to_string())?;
    Ok(())
}
