use std::{env, fs, io::{self, Read}, process::ExitCode};
use http_cache_key_analyzer::analyze_jsonl;
fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let input = if args.is_empty() || args.as_slice() == ["-"] {
        let mut s = String::new();
        io::stdin().read_to_string(&mut s).map_err(|e| e.to_string())?;
        s
    } else if args.as_slice() == ["--help"] || args.as_slice() == ["-h"] {
        println!("Usage: http-cache-key-analyzer [--input FILE | FILE | -]\nInput: JSONL request/response traces. Output: deterministic JSON report.");
        return Ok(());
    } else {
        let path = match args.as_slice() { [path] => path, [flag, path] if flag == "--input" => path, _ => return Err("usage: http-cache-key-analyzer [--input FILE | FILE | -]".into()) };
        fs::read_to_string(path).map_err(|e| e.to_string())?
    };
    let report = analyze_jsonl(&input);
    println!("{}", serde_json::to_string(&report).map_err(|e| e.to_string())?);
    Ok(())
}
fn main() -> ExitCode { match run() { Ok(()) => ExitCode::SUCCESS, Err(e) => { eprintln!("{e}"); ExitCode::FAILURE } } }
