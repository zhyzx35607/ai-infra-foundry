use clap::Parser as Clap;
use incremental_json_parser::{Limits, Parser};
use std::{
    fs::File,
    io::{self, Read},
    path::PathBuf,
};

#[derive(Clap)]
#[command(
    about = "Parse a JSON value stream incrementally; emits one JSONL record per completed value"
)]
struct Args {
    #[arg(value_name = "FILE")]
    file: Option<PathBuf>,
    #[arg(long, default_value_t = 4096)]
    chunk_size: usize,
    #[arg(long, default_value_t = 256)]
    max_depth: usize,
    #[arg(long,default_value_t=16*1024*1024)]
    max_token_size: usize,
    #[arg(long,default_value_t=1024*1024*1024)]
    max_input_size: usize,
    #[arg(long,default_value_t=64*1024*1024)]
    max_value_size: usize,
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let a = Args::parse();
    if a.chunk_size == 0 {
        return Err("chunk size must be positive".into());
    }
    let mut reader: Box<dyn Read> = match a.file {
        Some(p) => Box::new(File::open(p)?),
        None => Box::new(io::stdin()),
    };
    let mut parser = Parser::new(Limits {
        max_depth: a.max_depth,
        max_token_size: a.max_token_size,
        max_input_size: a.max_input_size,
        max_value_size: a.max_value_size,
    });
    let mut buf = vec![0; a.chunk_size];
    let mut index = 0usize;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        for value in parser.feed(&buf[..n])? {
            println!("{}", serde_json::json!({"index":index,"value":value}));
            index += 1;
        }
    }
    for value in parser.finish()? {
        println!("{}", serde_json::json!({"index":index,"value":value}));
        index += 1;
    }
    eprintln!("emitted {index} values");
    Ok(())
}
