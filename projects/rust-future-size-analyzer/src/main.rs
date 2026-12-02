use rust_future_size_analyzer::analyze_bytes;
use std::{
    env, fs,
    io::{self, Read},
    process,
};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = args.next().ok_or("usage: future-size <input.json|->")?;
    if args.next().is_some() {
        return Err("usage: future-size <input.json|->".into());
    }
    let bytes = if path == "-" {
        let mut b = Vec::new();
        io::stdin()
            .take((rust_future_size_analyzer::MAX_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut b)?;
        b
    } else {
        fs::read(path)?
    };
    let report = analyze_bytes(&bytes)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("future-size: {e}");
        process::exit(2);
    }
}
