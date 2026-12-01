use clap::{Parser, Subcommand};
use log_structured_vector_index::VectorIndex;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "vector-index",
    about = "Crash-recoverable mutable vector index"
)]
struct Cli {
    #[arg(long, global = true, default_value = "./vector-index-data")]
    data: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Ingest {
        id: String,
        vector: String,
        #[arg(long, default_value = "null")]
        metadata: String,
        #[arg(long, default_value_t = 3)]
        dimension: usize,
    },
    Search {
        vector: String,
        #[arg(short, long, default_value_t = 10)]
        k: usize,
        #[arg(long, default_value_t = 3)]
        dimension: usize,
    },
    Delete {
        id: String,
        #[arg(long, default_value_t = 3)]
        dimension: usize,
    },
    Inspect {
        #[arg(long, default_value_t = 3)]
        dimension: usize,
    },
    Recover {
        #[arg(long, default_value_t = 3)]
        dimension: usize,
    },
    Compact {
        #[arg(long, default_value_t = 3)]
        dimension: usize,
    },
}

fn parse_vector(input: &str) -> Result<Vec<f32>, Box<dyn std::error::Error>> {
    if input.starts_with('[') {
        Ok(serde_json::from_str(input)?)
    } else {
        input
            .split(',')
            .map(|part| Ok(part.trim().parse()?))
            .collect()
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    match cli.command {
        Command::Ingest {
            id,
            vector,
            metadata,
            dimension,
        } => {
            let mut index = VectorIndex::open(cli.data, dimension)?;
            index.append(id, parse_vector(&vector)?, serde_json::from_str(&metadata)?)?;
        }
        Command::Search {
            vector,
            k,
            dimension,
        } => {
            let index = VectorIndex::open(cli.data, dimension)?;
            for hit in index.search(&parse_vector(&vector)?, k)? {
                println!("{}\t{}\t{}", hit.id, hit.score, hit.metadata);
            }
        }
        Command::Delete { id, dimension } => {
            let mut index = VectorIndex::open(cli.data, dimension)?;
            index.delete(id)?;
        }
        Command::Inspect { dimension } => {
            let index = VectorIndex::open(cli.data, dimension)?;
            let (segments, live, deleted) = index.inspect()?;
            println!("segments={segments} live={live} tombstones={deleted}");
        }
        Command::Recover { dimension } => {
            let mut index = VectorIndex::open(cli.data, dimension)?;
            println!("recovered={}", index.recover()?);
        }
        Command::Compact { dimension } => {
            let mut index = VectorIndex::open(cli.data, dimension)?;
            index.compact_now()?;
        }
    }
    Ok(())
}
