use gpu_tile_autotuner::parse_and_search;
use std::io::{self, Read, Write};

const MAX_INPUT_BYTES: u64 = 1_048_576;

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let input_path = args.next();
    if let Some(extra) = args.next() {
        return Err(format!("unexpected argument {extra:?}\n{}", usage()));
    }
    if matches!(input_path.as_deref(), Some("-h" | "--help")) {
        println!("{}", usage());
        return Ok(());
    }

    let mut input = Vec::new();
    match input_path.as_deref() {
        Some("-") | None => {
            io::stdin()
                .take(MAX_INPUT_BYTES + 1)
                .read_to_end(&mut input)
                .map_err(|error| format!("cannot read stdin: {error}"))?;
        }
        Some(path) => {
            std::fs::File::open(path)
                .map_err(|error| format!("cannot open {path:?}: {error}"))?
                .take(MAX_INPUT_BYTES + 1)
                .read_to_end(&mut input)
                .map_err(|error| format!("cannot read {path:?}: {error}"))?;
        }
    }
    if input.len() as u64 > MAX_INPUT_BYTES {
        return Err(format!("input exceeds {MAX_INPUT_BYTES} bytes"));
    }
    let input = String::from_utf8(input).map_err(|error| format!("input is not UTF-8: {error}"))?;
    let report = parse_and_search(&input)?;
    let stdout = io::stdout();
    let mut output = stdout.lock();
    serde_json::to_writer_pretty(&mut output, &report).map_err(|error| error.to_string())?;
    output.write_all(b"\n").map_err(|error| error.to_string())?;
    Ok(())
}

fn usage() -> &'static str {
    "Usage: gpu-tile-autotuner [INPUT.json | -]\nReads one bounded JSON search description from INPUT.json or stdin and writes a JSON report."
}

fn main() {
    if let Err(error) = run() {
        eprintln!("gpu-tile-autotuner: {error}");
        std::process::exit(2);
    }
}
