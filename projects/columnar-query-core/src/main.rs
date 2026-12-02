use columnar_query_core::{run_query, Query};
use std::io::{self, BufRead, Write};
fn main() {
    let stdin = io::stdin();
    let mut output = io::BufWriter::new(io::stdout().lock());
    for (line_no, line) in stdin.lock().lines().enumerate() {
        let line = match line {
            Ok(line) if line.trim().is_empty() => continue,
            Ok(line) => line,
            Err(e) => {
                eprintln!("input error: {e}");
                std::process::exit(1);
            }
        };
        let result = serde_json::from_str::<Query>(&line)
            .map_err(|e| e.to_string())
            .and_then(|query| run_query(query).map_err(|e| e.to_string()));
        match result {
            Ok(report) => {
                if serde_json::to_writer(&mut output, &report).is_err() || writeln!(output).is_err()
                {
                    eprintln!("output error");
                    std::process::exit(1);
                }
            }
            Err(error) => {
                eprintln!("line {}: {error}", line_no + 1);
                std::process::exit(1);
            }
        }
    }
}
