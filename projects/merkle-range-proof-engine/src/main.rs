use clap::{Parser, Subcommand};
use merkle_range_proof_engine::{
    build, read_bounded, verify_inclusion, verify_range, InclusionProof, RangeProof, Root,
    DEFAULT_MAX_RECORDS, DEFAULT_MAX_RECORD_BYTES,
};
use std::{
    fs::File,
    io::{BufReader, Write},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Build roots and verify Merkle inclusion and contiguous range proofs")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Root {
        input: PathBuf,
        #[arg(long, default_value_t = DEFAULT_MAX_RECORDS)]
        max_records: u64,
        #[arg(long, default_value_t = DEFAULT_MAX_RECORD_BYTES)]
        max_record_bytes: usize,
        #[arg(long, default_value_t = 1u64 << 34)]
        max_input_bytes: u64,
    },
    Inclusion {
        input: PathBuf,
        index: u64,
        output: PathBuf,
        #[arg(long, default_value_t = DEFAULT_MAX_RECORDS)]
        max_records: u64,
    },
    Range {
        input: PathBuf,
        start: u64,
        end: u64,
        output: PathBuf,
        #[arg(long, default_value_t = DEFAULT_MAX_RECORDS)]
        max_records: u64,
    },
    VerifyInclusion {
        root: PathBuf,
        proof: PathBuf,
    },
    VerifyRange {
        root: PathBuf,
        proof: PathBuf,
    },
}
fn input(path: &PathBuf) -> Result<File, Box<dyn std::error::Error>> {
    Ok(File::open(path)?)
}
fn write_json(
    path: &PathBuf,
    value: &impl serde::Serialize,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut file = File::create(path)?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.write_all(b"\n")?;
    Ok(())
}
fn read_json<T: serde::de::DeserializeOwned>(
    path: &PathBuf,
) -> Result<T, Box<dyn std::error::Error>> {
    let bytes = read_bounded(File::open(path)?)?;
    Ok(serde_json::from_slice(&bytes)?)
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Root {
            input: path,
            max_records,
            max_record_bytes,
            max_input_bytes,
        } => {
            let (builder, _) = build(
                BufReader::new(input(&path)?),
                max_records,
                max_record_bytes,
                max_input_bytes,
            )?;
            println!("{}", serde_json::to_string(&builder.finish())?);
        }
        Command::Inclusion {
            input: path,
            index,
            output,
            max_records,
        } => {
            let (builder, records) = build(
                BufReader::new(input(&path)?),
                max_records,
                DEFAULT_MAX_RECORD_BYTES,
                1u64 << 34,
            )?;
            let record = records
                .get(index as usize)
                .ok_or("proof index is out of range")?;
            write_json(&output, &builder.inclusion_proof(index, record)?)?;
            println!("{{\"status\":\"proof_written\",\"kind\":\"inclusion\"}}");
        }
        Command::Range {
            input: path,
            start,
            end,
            output,
            max_records,
        } => {
            let (builder, _) = build(
                BufReader::new(input(&path)?),
                max_records,
                DEFAULT_MAX_RECORD_BYTES,
                1u64 << 34,
            )?;
            write_json(&output, &builder.range_proof(start, end)?)?;
            println!("{{\"status\":\"proof_written\",\"kind\":\"range\"}}");
        }
        Command::VerifyInclusion { root, proof } => {
            let expected: Root = read_json(&root)?;
            let proof: InclusionProof = read_json(&proof)?;
            let valid = verify_inclusion(&proof, &expected)?;
            println!("{{\"valid\":{valid},\"kind\":\"inclusion\"}}");
            if !valid {
                return Err("inclusion proof does not match root".into());
            }
        }
        Command::VerifyRange { root, proof } => {
            let expected: Root = read_json(&root)?;
            let proof: RangeProof = read_json(&proof)?;
            let valid = verify_range(&proof, &expected)?;
            println!("{{\"valid\":{valid},\"kind\":\"range\"}}");
            if !valid {
                return Err("range proof does not match root".into());
            }
        }
    }
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!(
            "{{\"error\":{}}}",
            serde_json::to_string(&error.to_string())
                .unwrap_or_else(|_| "\"unknown error\"".into())
        );
        std::process::exit(2);
    }
}
