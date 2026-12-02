use parquet_statistics_pruner::{evaluate, Input};
use std::{
    env, fs,
    io::{self, Read},
};
fn main() {
    if let Err(e) = run() {
        eprintln!("parquet-statistics-pruner: {e}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let input = if let Some(path) = args.next() {
        if args.next().is_some() {
            return Err("usage: parquet-statistics-pruner [fixture.json]".into());
        }
        fs::read_to_string(path).map_err(|e| e.to_string())?
    } else {
        let mut s = String::new();
        io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| e.to_string())?;
        s
    };
    let parsed: Input =
        serde_json::from_str(&input).map_err(|e| format!("invalid metadata: {e}"))?;
    let report = evaluate(parsed);
    serde_json::to_writer_pretty(io::stdout(), &report).map_err(|e| e.to_string())?;
    println!();
    Ok(())
}
