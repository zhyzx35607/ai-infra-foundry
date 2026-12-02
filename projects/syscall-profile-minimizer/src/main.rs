use std::env;
use std::fs::File;
use std::io::{self, BufReader};
use syscall_profile_minimizer::{minimize, parse_trace, read_capabilities};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut capabilities = None;
    let mut trace = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--capabilities" => capabilities = args.next(),
            "--trace" => trace = args.next(),
            "--help" | "-h" => { println!("Usage: syscall-profile-minimizer --capabilities FILE --trace FILE\nUse - for stdin as trace."); return Ok(()); }
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    let capabilities = capabilities.ok_or_else(|| "missing --capabilities FILE".to_owned())?;
    let trace = trace.ok_or_else(|| "missing --trace FILE".to_owned())?;
    let input = read_capabilities(File::open(capabilities).map_err(|e| e.to_string())?)?;
    let frequencies = if trace == "-" { parse_trace(BufReader::new(io::stdin().lock()))? } else { parse_trace(BufReader::new(File::open(trace).map_err(|e| e.to_string())?))? };
    let report = minimize(input, frequencies)?;
    println!("{}", serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?);
    Ok(())
}

fn main() { if let Err(error) = run() { eprintln!("error: {error}"); std::process::exit(2); } }
