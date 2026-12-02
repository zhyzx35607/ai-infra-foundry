use agent_protocol_fuzzer::{generate, minimize, ProtocolState, Rules, Trace};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Seeded model-based fuzzer for agent tool protocols")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Run {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 100)]
        cases: usize,
        #[arg(long, default_value_t = 32)]
        steps: usize,
        #[arg(long)]
        mutate: Option<String>,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    Replay {
        #[arg(long)]
        input: PathBuf,
    },
}
#[derive(Debug, Serialize, Deserialize)]
struct Record {
    seed: u64,
    trace: Trace,
    violation: Option<agent_protocol_fuzzer::Violation>,
    minimized: Option<Trace>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum ReplayRecord {
    Output(Record),
    Trace(Trace),
}
fn emit(record: &Record, out: &mut dyn Write) -> Result<(), Box<dyn std::error::Error>> {
    serde_json::to_writer(&mut *out, record)?;
    writeln!(out)?;
    Ok(())
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let rules = Rules::default();
    match cli.command {
        Command::Run {
            seed,
            cases,
            steps,
            mutate,
            output,
        } => {
            let mut file = output.map(File::create).transpose()?;
            let mut stdout = std::io::stdout().lock();
            let out: &mut dyn Write = match file.as_mut() {
                Some(f) => f,
                None => &mut stdout,
            };
            for i in 0..cases {
                let s = generate(
                    seed.wrapping_add(i as u64),
                    steps,
                    &rules,
                    mutate.as_deref(),
                );
                let v = ProtocolState::default().check(&s, &rules);
                let minimized = v.as_ref().map(|x| minimize(&s, &rules, &x.invariant));
                emit(
                    &Record {
                        seed: s.seed,
                        trace: s,
                        violation: v,
                        minimized,
                    },
                    out,
                )?;
            }
        }
        Command::Replay { input } => {
            for (n, line) in BufReader::new(File::open(input)?).lines().enumerate() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                let trace = match serde_json::from_str::<ReplayRecord>(&line)? {
                    ReplayRecord::Output(record) => record.trace,
                    ReplayRecord::Trace(trace) => trace,
                };
                let violation = ProtocolState::default().check(&trace, &rules);
                let minimized = violation
                    .as_ref()
                    .map(|v| minimize(&trace, &rules, &v.invariant));
                emit(
                    &Record {
                        seed: trace.seed,
                        trace,
                        violation,
                        minimized,
                    },
                    &mut std::io::stdout().lock(),
                )
                .map_err(|e| format!("line {}: {e}", n + 1))?;
            }
        }
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1)
    }
}
