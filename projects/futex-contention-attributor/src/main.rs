use futex_contention_attributor::{analyze, generate, parse_jsonl};
use std::{
    env,
    fs::File,
    io::{self, BufReader, Read},
    process::ExitCode,
};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut gen = None;
    let mut path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--generate" => gen = Some(args.next().ok_or("--generate requires a pattern")?),
            "-h" | "--help" => {
                println!("Usage: futex-contention-attributor [--generate simple|convoy|wake-without-progress|incomplete] [TRACE.jsonl]\nReads version 1 JSONL futex events or emits a deterministic synthetic report.");
                return Ok(());
            }
            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}")),
            _ if path.is_none() => path = Some(arg),
            _ => return Err("only one input path is accepted".into()),
        }
    }
    let report = if let Some(pattern) = gen {
        analyze(&generate(&pattern)?)
    } else {
        let mut text = String::new();
        if let Some(path) = path {
            BufReader::new(File::open(path).map_err(|e| e.to_string())?)
                .read_to_string(&mut text)
                .map_err(|e| e.to_string())?;
        } else {
            io::stdin()
                .read_to_string(&mut text)
                .map_err(|e| e.to_string())?;
        }
        analyze(&parse_jsonl(io::Cursor::new(text))?)
    };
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
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
