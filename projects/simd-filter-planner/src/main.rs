use simd_filter_planner::{run, Request};
use std::io::{self, Read};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let request: Request = serde_json::from_str(&input)?;
    let output = run(request)?;
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}
