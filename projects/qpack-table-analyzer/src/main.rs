use qpack_table_analyzer::{analyze, Input};
use std::{
    env, fs,
    io::{self, Read},
    process::ExitCode,
};

const MAX_JSON_BYTES: u64 = 8 * 1024 * 1024;

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let arg = args.next();
    if args.next().is_some() {
        return Err("usage: qpack-table-analyzer [FILE]".into());
    }
    let mut input: Box<dyn Read> = if let Some(path) = arg {
        Box::new(fs::File::open(path).map_err(|e| e.to_string())?)
    } else {
        Box::new(io::stdin())
    };
    let mut bytes = Vec::new();
    input
        .by_ref()
        .take(MAX_JSON_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_JSON_BYTES {
        return Err(format!("JSON input exceeds {MAX_JSON_BYTES} bytes"));
    }
    let text = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
    let input: Input = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let report = analyze(&input);
    println!(
        "{}",
        serde_json::to_string(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("qpack-table-analyzer: {e}");
            ExitCode::FAILURE
        }
    }
}
