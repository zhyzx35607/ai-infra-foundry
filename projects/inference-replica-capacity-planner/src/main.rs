use inference_replica_capacity_planner::{plan, WorkloadSpec};
use std::{env, fs};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let config = args
        .next()
        .ok_or("usage: inference-replica-capacity-planner <config.json> [output.json]")?;
    let output = args.next();
    if args.next().is_some() {
        return Err("usage: inference-replica-capacity-planner <config.json> [output.json]".into());
    }
    let input = fs::read_to_string(config)?;
    let spec: WorkloadSpec = serde_json::from_str(&input)?;
    let report = plan(&spec).map_err(std::io::Error::other)?;
    let json = serde_json::to_string_pretty(&report)?;
    if let Some(path) = output {
        fs::write(path, json)?;
    } else {
        println!("{json}");
    }
    Ok(())
}
