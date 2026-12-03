use embedding_threshold_calibrator::{calibrate, read_jsonl, MAX_ROWS};
use std::{
    env,
    fs::File,
    io::{self, BufReader},
    process,
};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut max_rows = MAX_ROWS;
    let mut path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-rows" => {
                max_rows = args
                    .next()
                    .ok_or("--max-rows requires a value")?
                    .parse()
                    .map_err(|_| "invalid --max-rows")?
            }
            "--help" | "-h" => {
                println!("Usage: embedding-threshold-calibrator [--max-rows N] PAIRS.jsonl\nEach JSONL row has score in [0,1], boolean label, and optional segment. Use - to read stdin.");
                return Ok(());
            }
            _ if path.is_none() => path = Some(arg),
            _ => return Err("expected exactly one JSONL input path".into()),
        }
    }
    let path = path.ok_or("missing JSONL input path (see --help)")?;
    let reader: Box<dyn io::BufRead> = if path == "-" {
        Box::new(io::BufReader::new(io::stdin().lock()))
    } else {
        Box::new(BufReader::new(
            File::open(&path).map_err(|error| format!("{path}: {error}"))?,
        ))
    };
    let rows = read_jsonl(reader, max_rows)?;
    let result = calibrate(&rows)?;
    println!(
        "{}",
        serde_json::to_string(&result).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
