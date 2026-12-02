use std::{env, fs, path::PathBuf};
use syscall_batch_planner::{plan, Workload};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let mut input = None;
    let mut output = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--input") => input = args.next().map(PathBuf::from),
            Some("--output") => output = args.next().map(PathBuf::from),
            _ => return Err("usage: syscall-batch-planner --input FILE [--output FILE]".into()),
        }
    }
    let input = input.ok_or("missing required --input FILE")?;
    let workload: Workload = serde_json::from_slice(&fs::read(input)?)?;
    let report = plan(&workload).map_err(std::io::Error::other)?;
    let json = serde_json::to_string_pretty(&report)?;
    if let Some(path) = output {
        fs::write(path, json)?;
    } else {
        println!("{json}");
    }
    Ok(())
}
