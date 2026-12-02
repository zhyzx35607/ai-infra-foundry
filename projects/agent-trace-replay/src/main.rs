use agent_trace_replay::{
    compare, export_slice, read_jsonl, replay, ExportOptions, DEFAULT_MAX_EVENTS, DEFAULT_MAX_LINE,
};
use clap::{Parser, Subcommand};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, BufReader, BufWriter},
    path::PathBuf,
    process::ExitCode,
};

#[derive(Parser)]
#[command(about = "Validate, replay, compare, and safely slice agent tool-call JSONL traces")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Validate {
        trace: PathBuf,
    },
    Compare {
        left: PathBuf,
        right: PathBuf,
    },
    Replay {
        trace: PathBuf,
    },
    Export {
        trace: PathBuf,
        #[arg(long)]
        from: u64,
        #[arg(long)]
        through: u64,
        #[arg(long, default_value_t = 1000)]
        max_events: usize,
        #[arg(long, default_value_t = 65536)]
        max_payload_bytes: usize,
        #[arg(long = "redact")]
        redact: Vec<String>,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}
fn read(path: &PathBuf) -> Result<Vec<agent_trace_replay::Event>, Box<dyn std::error::Error>> {
    Ok(read_jsonl(
        BufReader::new(File::open(path)?),
        DEFAULT_MAX_EVENTS,
        DEFAULT_MAX_LINE,
    )?)
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Validate { trace } => {
            let events = read(&trace)?;
            println!("valid: {} events", events.len());
        }
        Command::Replay { trace } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&replay(&read(&trace)?)?)?
            );
        }
        Command::Compare { left, right } => match compare(&read(&left)?, &read(&right)?)? {
            None => println!("identical"),
            Some(d) => {
                println!("{}", serde_json::to_string_pretty(&d)?);
                std::process::exit(1);
            }
        },
        Command::Export {
            trace,
            from,
            through,
            max_events,
            max_payload_bytes,
            redact,
            output,
        } => {
            let events = read(&trace)?;
            let options = ExportOptions {
                max_events,
                max_payload_bytes,
                redact: redact.into_iter().collect::<BTreeSet<_>>(),
            };
            if let Some(path) = output {
                export_slice(
                    &events,
                    from,
                    through,
                    &options,
                    BufWriter::new(File::create(path)?),
                )?;
            } else {
                export_slice(&events, from, through, &options, io::stdout().lock())?;
            }
        }
    }
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
