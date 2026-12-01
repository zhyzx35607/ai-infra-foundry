use clap::Parser as Clap;
use incremental_json_parser::{Limits, Parser};
use std::{
    fs::File,
    io::{self, Read},
    path::PathBuf,
};
#[derive(Clap)]
#[command(about = "Validate JSON incrementally and optionally emit parser events")]
struct Args {
    #[arg(value_name = "FILE")]
    file: Option<PathBuf>,
    #[arg(long, default_value_t = 4096)]
    chunk_size: usize,
    #[arg(long)]
    events: bool,
    #[arg(long, default_value_t = 256)]
    max_depth: usize,
    #[arg(long, default_value_t=16*1024*1024)]
    max_token_size: usize,
    #[arg(long, default_value_t=1024*1024*1024)]
    max_input_size: usize,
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
    };
    let mut reader: Box<dyn Read> = match a.file {
        Some(p) => Box::new(File::open(p)?),
        None => Box::new(io::stdin()),
    };
    let mut p = Parser::new(Limits {
        max_depth: a.max_depth,
        max_token_size: a.max_token_size,
        max_input_size: a.max_input_size,
    });
    let mut buf = vec![0; a.chunk_size];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let events = p.feed(&buf[..n])?;
        if a.events {
            for e in events {
                println!("{e:?}")
            }
        }
    }
    let events = p.finish()?;
    if a.events {
        for e in events {
            println!("{e:?}")
        }
    } else {
        println!("valid JSON")
    };
    Ok(())
}
