use std::error::Error;
use std::io::{BufRead, BufReader, Error as IoError, ErrorKind, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use clap::{Parser, Subcommand};
use segmented_wal_rs::{inspect, read_all, recover, Durability, Wal, WalConfig};

const CLI_SEGMENT_SIZE: u64 = 4 * 1024 * 1024;
const CLI_MAX_RECORD_SIZE: u32 = 1024 * 1024;

#[derive(Debug, Parser)]
#[command(
    name = "segmented-wal",
    about = "Append, inspect, and recover a checksummed segmented WAL"
)]
struct Cli {
    #[command(subcommand)]
    command: CommandKind,
}

#[derive(Debug, Subcommand)]
enum CommandKind {
    /// Append one UTF-8 record and acknowledge it after syncing to disk.
    Append {
        #[arg(long)]
        dir: PathBuf,
        #[arg(long)]
        text: String,
    },
    /// Scan all segments and report their contents without modifying them.
    Inspect {
        #[arg(long)]
        dir: PathBuf,
    },
    /// Recover the WAL, truncating only an incomplete final record.
    Recover {
        #[arg(long)]
        dir: PathBuf,
    },
    /// Kill a writer subprocess and verify that every acknowledged record survived.
    CrashVerify {
        #[arg(long, default_value_t = 5000)]
        records: u64,
        #[arg(long, default_value_t = 79)]
        seed: u64,
    },
    /// Internal subprocess command used by crash-verify.
    #[command(hide = true)]
    CrashWorker {
        #[arg(long)]
        dir: PathBuf,
        #[arg(long)]
        records: u64,
    },
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    match Cli::parse().command {
        CommandKind::Append { dir, text } => {
            let wal = Wal::open(&dir, config(Durability::SyncEach))?;
            let sequence = wal.append(text.as_bytes())?;
            println!("acknowledged sequence {sequence}");
        }
        CommandKind::Inspect { dir } => {
            let summary = inspect(&dir, CLI_MAX_RECORD_SIZE)?;
            print_summary("inspected", &summary);
        }
        CommandKind::Recover { dir } => {
            let summary = recover(&dir, CLI_MAX_RECORD_SIZE)?;
            print_summary("recovered", &summary);
        }
        CommandKind::CrashVerify { records, seed } => {
            if records == 0 {
                return Err(invalid_input("--records must be greater than zero").into());
            }
            crash_verify(records, seed)?;
        }
        CommandKind::CrashWorker { dir, records } => crash_worker(&dir, records)?,
    }
    Ok(())
}

fn config(durability: Durability) -> WalConfig {
    WalConfig {
        segment_size: CLI_SEGMENT_SIZE,
        max_record_size: CLI_MAX_RECORD_SIZE,
        durability,
    }
}

fn crash_worker(dir: &PathBuf, records: u64) -> Result<(), Box<dyn Error>> {
    let wal = Wal::open(dir, config(Durability::SyncEach))?;
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    for index in 1..=records {
        let payload = crash_payload(index);
        let sequence = wal.append(&payload)?;
        writeln!(output, "ACK {sequence}")?;
        output.flush()?;
    }
    Ok(())
}

fn crash_verify(records: u64, seed: u64) -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let acknowledged_target = crash_point(records, seed);
    let executable = std::env::current_exe()?;
    let mut child = Command::new(executable)
        .arg("crash-worker")
        .arg("--dir")
        .arg(directory.path())
        .arg("--records")
        .arg(records.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| invalid_data("crash worker stdout was not captured"))?;
    let mut reader = BufReader::new(stdout);
    let mut acknowledged = 0u64;
    let mut killed = false;
    let mut line = String::new();
    loop {
        line.clear();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            break;
        }
        let mut fields = line.split_whitespace();
        let marker = fields.next();
        let sequence = fields.next().and_then(|value| value.parse::<u64>().ok());
        if marker != Some("ACK") || fields.next().is_some() || sequence != Some(acknowledged + 1) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(
                invalid_data(format!("invalid crash-worker acknowledgement: {line:?}")).into(),
            );
        }
        acknowledged += 1;
        if acknowledged == acknowledged_target {
            match child.kill() {
                Ok(()) => killed = true,
                Err(error) if error.kind() == ErrorKind::InvalidInput => {
                    // The worker completed between writing the acknowledgement and the kill.
                }
                Err(error) => return Err(error.into()),
            }
            break;
        }
    }
    let status = child.wait()?;
    if !status.success() && !killed {
        return Err(invalid_data(format!("crash worker exited with status {status}")).into());
    }

    let summary = recover(directory.path(), CLI_MAX_RECORD_SIZE)?;
    let recovered = read_all(directory.path(), CLI_MAX_RECORD_SIZE)?;
    if recovered.len() < acknowledged as usize {
        return Err(invalid_data(format!(
            "durability contract violated: acknowledged {acknowledged} records but recovered {}",
            recovered.len()
        ))
        .into());
    }
    for (index, record) in recovered.iter().enumerate() {
        let expected_sequence = index as u64 + 1;
        if record.sequence != expected_sequence
            || record.payload != crash_payload(expected_sequence)
        {
            return Err(invalid_data(format!(
                "recovered record {} did not match the ordered writer stream",
                expected_sequence
            ))
            .into());
        }
    }
    if summary.records != recovered.len() as u64 {
        return Err(invalid_data("recovery summary count did not match scanned records").into());
    }

    println!(
        "crash verification passed: acknowledged={acknowledged}, recovered={}; target={acknowledged_target}, seed={seed}",
        recovered.len()
    );
    print_summary("recovered", &summary);
    Ok(())
}

fn crash_payload(index: u64) -> Vec<u8> {
    format!("crash-record-{index}").into_bytes()
}

fn crash_point(records: u64, seed: u64) -> u64 {
    // A small deterministic LCG makes repeated invocations reproducible without a rand dependency.
    let mut state = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    1 + state % records
}

fn print_summary(label: &str, summary: &segmented_wal_rs::RecoverySummary) {
    println!(
        "{label}: records={}, segments={}, first_sequence={}, last_sequence={}, truncated_bytes={}, bytes_scanned={}",
        summary.records,
        summary.segments,
        display_optional(summary.first_sequence),
        display_optional(summary.last_sequence),
        summary.truncated_bytes,
        summary.bytes_scanned
    );
}

fn display_optional(value: Option<u64>) -> String {
    value.map_or_else(|| "none".to_owned(), |number| number.to_string())
}

fn invalid_input(message: impl Into<String>) -> IoError {
    IoError::new(ErrorKind::InvalidInput, message.into())
}

fn invalid_data(message: impl Into<String>) -> IoError {
    IoError::new(ErrorKind::InvalidData, message.into())
}
