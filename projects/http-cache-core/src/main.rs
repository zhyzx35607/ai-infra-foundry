use http_cache_core::{evaluate, JsonlInput};
use std::io::{self, BufRead};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for (index, line) in io::stdin().lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let input: JsonlInput =
            serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", index + 1))?;
        let request = input.request.unwrap_or_default();
        let decision = evaluate(&request, &input.response, input.now, input.shared);
        println!("{}", serde_json::to_string(&decision)?);
    }
    Ok(())
}
