use attention_kernel_planner::{Candidate, PlannerInput, TileConfig};
use serde::Serialize;
use std::{
    env,
    fs::File,
    io::{self, BufRead, BufReader, Write},
    process,
};

#[derive(Serialize)]
struct SweepReport<'a> {
    schema_version: u32,
    workload_id: &'a str,
    selected: Option<TileConfig>,
    candidate_table: &'a [Candidate],
    assumptions: &'a [String],
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let command = args.next().ok_or_else(usage)?;
    if command == "--help" || command == "-h" {
        println!("{}", usage());
        return Ok(());
    }
    if command != "sweep" {
        return Err(usage());
    }
    let path = args.next().unwrap_or_else(|| "-".into());
    if args.next().is_some() {
        return Err(usage());
    }
    let reader: Box<dyn BufRead> = if path == "-" {
        Box::new(io::BufReader::new(io::stdin().lock()))
    } else {
        Box::new(BufReader::new(
            File::open(&path).map_err(|error| format!("{path}: {error}"))?,
        ))
    };
    sweep(reader, io::stdout().lock())
}

fn sweep<R: BufRead, W: Write>(reader: R, mut writer: W) -> Result<(), String> {
    for (line_index, line) in reader.lines().enumerate() {
        let line = line.map_err(|error| error.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let input: PlannerInput = serde_json::from_str(&line)
            .map_err(|error| format!("line {}: {error}", line_index + 1))?;
        let plan = input
            .plan()
            .map_err(|error| format!("line {} ({}): {error}", line_index + 1, input.workload.id))?;
        let report = SweepReport {
            schema_version: 1,
            workload_id: &plan.workload_id,
            selected: plan.selected,
            candidate_table: &plan.candidates,
            assumptions: &plan.assumptions,
        };
        serde_json::to_writer(&mut writer, &report).map_err(|error| error.to_string())?;
        writeln!(writer).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn usage() -> String {
    "Usage: attention-kernel-planner sweep [WORKLOADS.jsonl|-]\nEach JSONL line contains schema_version, workload, and hardware; output is one JSON candidate table per workload.".into()
}

fn main() {
    if let Err(error) = run() {
        eprintln!("attention-kernel-planner: {error}");
        process::exit(2);
    }
}
