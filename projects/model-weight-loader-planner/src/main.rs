use model_weight_loader_planner::{plan, Input};
use std::{
    env, fs,
    io::{self, Read},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut json = String::new();
    if let Some(path) = env::args().nth(1) {
        json = fs::read_to_string(path)?;
    } else {
        io::stdin().read_to_string(&mut json)?;
    }
    let input: Input = serde_json::from_str(&json)?;
    let result = plan(&input)?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    if !result.feasible {
        std::process::exit(2);
    }
    Ok(())
}
