use inference_roofline_analyzer::{analyze, Workload};
use std::{
    env, fs,
    io::{self, Read},
    process,
};

const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = args.next();
    if args.next().is_some() {
        return Err("usage: inference-roofline-analyzer [workload.json]".into());
    }
    let input = if let Some(path) = path {
        fs::read(path)?
    } else {
        let mut bytes = Vec::new();
        io::stdin()
            .take((MAX_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        bytes
    };
    if input.len() > MAX_INPUT_BYTES {
        return Err("workload exceeds 32 MiB input limit".into());
    }
    let workload: Workload = serde_json::from_slice(&input)?;
    let report = analyze(&workload)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
