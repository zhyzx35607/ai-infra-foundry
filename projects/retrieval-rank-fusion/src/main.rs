use retrieval_rank_fusion::{fuse, read_queries, MAX_QUERIES};
use std::{
    env,
    fs::File,
    io::{self, BufReader},
    process,
};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut maximum = MAX_QUERIES;
    let mut path = None;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--max-queries" => {
                maximum = args
                    .next()
                    .ok_or("--max-queries requires a value")?
                    .parse()
                    .map_err(|_| "invalid --max-queries")?
            }
            "--help" | "-h" => {
                println!("Usage: retrieval-rank-fusion [--max-queries N] QUERIES.jsonl\nEach JSONL record is one query with ranked source candidates and optional relevance judgments. Use - to read stdin.");
                return Ok(());
            }
            _ if path.is_none() => path = Some(argument),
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
    for query in read_queries(reader, maximum)? {
        println!(
            "{}",
            serde_json::to_string(&fuse(&query).map_err(|error| error.to_string())?)
                .map_err(|error| error.to_string())?
        );
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
