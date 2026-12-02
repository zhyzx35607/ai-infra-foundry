use clap::Parser;
use std::{
    fs::File,
    io::{BufRead, BufReader},
    path::PathBuf,
};
use trace_tail_sampler::{Config, Sampler, Span};

#[derive(Parser)]
#[command(about = "Bounded stateful trace tail sampler; JSONL spans use schema_version 1")]
struct Args {
    input: PathBuf,
    config: PathBuf,
}
fn main() {
    if let Err(e) = run() {
        eprintln!("trace-tail-sampler: {e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let a = Args::parse();
    let config: Config = serde_json::from_reader(File::open(a.config)?)?;
    let mut sampler = Sampler::new(config)?;
    for line in BufReader::new(File::open(a.input)?).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let mut v: serde_json::Value = serde_json::from_str(&line)?;
        if v.get("schema_version").and_then(|x| x.as_u64()) != Some(1) {
            return Err("input span schema_version must be 1".into());
        }
        v.as_object_mut()
            .ok_or("span must be a JSON object")?
            .remove("schema_version");
        let span: Span = serde_json::from_value(v)?;
        for d in sampler.ingest(span) {
            println!(
                "{}",
                serde_json::json!({"schema_version":1,"type":"decision","decision":d})
            );
        }
    }
    for d in sampler.flush() {
        println!(
            "{}",
            serde_json::json!({"schema_version":1,"type":"decision","decision":d})
        );
    }
    eprintln!(
        "stats={}",
        serde_json::json!({"schema_version":1,"type":"stats","stats":sampler.stats})
    );
    Ok(())
}
