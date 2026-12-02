use procfs_resource_sampler::Sampler;
use serde::Deserialize;
use std::io::{self, BufRead};
use std::path::PathBuf;

#[derive(Deserialize)]
struct Request {
    root: PathBuf,
    pids: Vec<u32>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("procfs-resource-sampler: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let stdin = io::stdin();
    let mut sampler = Sampler::default();
    for (line_number, line) in stdin.lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let request: Request = serde_json::from_str(&line)
            .map_err(|error| format!("line {}: {error}", line_number + 1))?;
        let report = sampler.sample(&request.root, &request.pids);
        serde_json::to_writer(io::stdout().lock(), &report)?;
        println!();
    }
    Ok(())
}
