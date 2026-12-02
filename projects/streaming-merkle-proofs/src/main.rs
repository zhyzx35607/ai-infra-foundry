use clap::{Parser, Subcommand};
use std::fs::File;
use std::io::{self, BufReader, Seek};
use streaming_merkle_proofs::{
    build, build_proof, read_bounded, verify, Proof, Root, DEFAULT_MAX_RECORDS,
};

trait ReadSeek: io::BufRead + Seek {}
impl<T: io::BufRead + Seek> ReadSeek for T {}

#[derive(Parser)]
#[command(about = "Build and verify versioned streaming Merkle proofs from line-delimited records")]
struct Args {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Root {
        #[arg(default_value = "-")]
        input: String,
        #[arg(long, default_value_t=DEFAULT_MAX_RECORDS)]
        max_records: u64,
    },
    Proof {
        index: u64,
        #[arg(default_value = "-")]
        input: String,
        #[arg(long, default_value_t=DEFAULT_MAX_RECORDS)]
        max_records: u64,
    },
    Verify {
        #[arg(long)]
        root: String,
    },
}
fn root_input(name: &str) -> Result<Box<dyn io::BufRead>, Box<dyn std::error::Error>> {
    if name == "-" {
        Ok(Box::new(BufReader::new(io::stdin())))
    } else {
        Ok(Box::new(BufReader::new(File::open(name)?)))
    }
}
fn proof_input(name: &str) -> Result<Box<dyn ReadSeek>, Box<dyn std::error::Error>> {
    if name == "-" {
        let mut file = tempfile::tempfile()?;
        io::copy(&mut io::stdin().lock(), &mut file)?;
        file.rewind()?;
        Ok(Box::new(BufReader::new(file)))
    } else {
        Ok(Box::new(BufReader::new(File::open(name)?)))
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Args::parse().command {
        Command::Root {
            input: path,
            max_records,
        } => println!(
            "{}",
            serde_json::to_string(&build(root_input(&path)?, max_records)?)?
        ),
        Command::Proof {
            index,
            input: path,
            max_records,
        } => println!(
            "{}",
            serde_json::to_string(&build_proof(proof_input(&path)?, index, max_records)?)?
        ),
        Command::Verify { root } => {
            let root: Root = serde_json::from_str(&root)?;
            let mut stdin = io::stdin().lock();
            let bytes = read_bounded(&mut stdin)?;
            let proof: Proof = serde_json::from_slice(&bytes)?;
            println!("{}", verify(&proof, &root)?);
        }
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(2);
    }
}
