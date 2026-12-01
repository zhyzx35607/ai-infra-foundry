use clap::{Parser, Subcommand};
use incremental_merkle::{verify_range, MerkleIndex, Record};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "Build and prove ordered JSONL Merkle indexes")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Build {
        input: PathBuf,
        output: PathBuf,
    },
    Update {
        index: PathBuf,
        operation: String,
        key: String,
        value: Option<String>,
    },
    Prove {
        index: PathBuf,
        start: usize,
        end: usize,
    },
    Verify {
        root: String,
        proof: PathBuf,
    },
}
fn read_records(path: &PathBuf) -> Result<Vec<Record>, Box<dyn std::error::Error>> {
    BufReader::new(File::open(path)?)
        .lines()
        .filter(|line| line.as_ref().is_ok_and(|s| !s.trim().is_empty()))
        .map(|line| Ok(serde_json::from_str(&line?)?))
        .collect()
}
fn write_records(path: &PathBuf, index: &MerkleIndex) -> Result<(), Box<dyn std::error::Error>> {
    let mut file = File::create(path)?;
    for record in index.records() {
        serde_json::to_writer(&mut file, &record)?;
        file.write_all(b"\n")?;
    }
    Ok(())
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Build { input, output } => {
            let index = MerkleIndex::from_records(read_records(&input)?)?;
            write_records(&output, &index)?;
            println!("{}", hex::encode(index.root()));
        }
        Command::Update {
            index: path,
            operation,
            key,
            value,
        } => {
            let mut index = MerkleIndex::from_records(read_records(&path)?)?;
            match operation.as_str() {
                "insert" => index.insert(
                    key,
                    serde_json::from_str(value.as_deref().ok_or("insert requires value")?)?,
                )?,
                "replace" => index.replace(
                    &key,
                    serde_json::from_str(value.as_deref().ok_or("replace requires value")?)?,
                )?,
                "delete" => index.delete(&key)?,
                _ => return Err("operation must be insert, replace, or delete".into()),
            }
            write_records(&path, &index)?;
            println!("{}", hex::encode(index.root()));
        }
        Command::Prove {
            index: path,
            start,
            end,
        } => {
            let index = MerkleIndex::from_records(read_records(&path)?)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&index.prove_range(start, end)?)?
            );
        }
        Command::Verify { root, proof } => {
            let root: [u8; 32] = hex::decode(root)?
                .try_into()
                .map_err(|_| "root must be a 32-byte hex digest")?;
            let proof = serde_json::from_reader(File::open(proof)?)?;
            if !verify_range(&root, &proof) {
                return Err("proof verification failed".into());
            }
            println!("valid");
        }
    }
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
