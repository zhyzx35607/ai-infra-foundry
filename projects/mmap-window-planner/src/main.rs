use mmap_window_planner::{plan, Workload};
use std::io::{self, Read};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = String::new(); io::stdin().read_to_string(&mut input)?;
    let workload: Workload = serde_json::from_str(&input)?;
    let result = plan(&workload)?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
