use grpc_load_balancing_sim::{simulate, Scenario};
use std::{env, fs};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() != 2 || args[0] != "simulate" {
        return Err("usage: grpc-load-balancing-sim simulate SCENARIO.json".into());
    }
    let scenario: Scenario = serde_json::from_slice(&fs::read(&args[1])?)?;
    println!("{}", serde_json::to_string_pretty(&simulate(&scenario)?)?);
    Ok(())
}
