use gpu_checkpoint_planner::Input;
use std::{
    env, fs,
    io::{self, Read},
};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut s = String::new();
    if let Some(path) = env::args().nth(1) {
        s = fs::read_to_string(path)?
    } else {
        io::stdin().read_to_string(&mut s)?;
    }
    let input: Input = serde_json::from_str(&s)?;
    let result = gpu_checkpoint_planner::plan(&input)?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    if !result.feasible {
        std::process::exit(2)
    }
    Ok(())
}
