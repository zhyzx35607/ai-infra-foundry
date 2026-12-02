use std::{env, fs, process};
use tensor_quantization_planner::{plan, Request};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: tensor-quantization-planner <request.json>")?;
    if args.next().is_some() {
        return Err("expected one request path".into());
    }
    let request: Request = serde_json::from_slice(&fs::read(path)?)?;
    let report = plan(&request).map_err(std::io::Error::other)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("tensor-quantization-planner: {error}");
        process::exit(2);
    }
}
