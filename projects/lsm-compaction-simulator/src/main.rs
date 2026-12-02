use lsm_compaction_simulator::report::write_reports;
use lsm_compaction_simulator::sweep::{run as run_sweep, write_jsonl as write_sweep, SweepConfig};
use lsm_compaction_simulator::workload::{generate, read_jsonl, write_jsonl, GeneratorConfig};
use lsm_compaction_simulator::{Config, Simulator};
use std::env;
use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::process::ExitCode;

fn main() -> ExitCode {
    match execute(env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn execute(args: Vec<String>) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("generate") => {
            let config_path = args
                .get(1)
                .ok_or("usage: lsm-compaction-simulator generate CONFIG.json OUTPUT.jsonl")?;
            let output_path = args
                .get(2)
                .ok_or("usage: lsm-compaction-simulator generate CONFIG.json OUTPUT.jsonl")?;
            let config: GeneratorConfig = read_json(config_path)?;
            let records = generate(&config)?;
            write_jsonl(
                &mut BufWriter::new(File::create(output_path).map_err(io_error)?),
                &records,
            )?;
        }
        Some("simulate") => {
            let config_path = args.get(1).ok_or(
                "usage: lsm-compaction-simulator simulate CONFIG.json WORKLOAD.jsonl REPORT.jsonl",
            )?;
            let workload_path = args.get(2).ok_or(
                "usage: lsm-compaction-simulator simulate CONFIG.json WORKLOAD.jsonl REPORT.jsonl",
            )?;
            let report_path = args.get(3).ok_or(
                "usage: lsm-compaction-simulator simulate CONFIG.json WORKLOAD.jsonl REPORT.jsonl",
            )?;
            let config: Config = read_json(config_path)?;
            let records = read_jsonl(BufReader::new(File::open(workload_path).map_err(io_error)?))?;
            let mut simulator = Simulator::new(config)?;
            let reports = records
                .iter()
                .map(|record| simulator.apply(record))
                .collect::<Result<Vec<_>, _>>()?;
            write_reports(
                &mut BufWriter::new(File::create(report_path).map_err(io_error)?),
                &reports,
            )
            .map_err(|e| e.to_string())?;
        }
        Some("sweep") => {
            let config_path = args
                .get(1)
                .ok_or("usage: lsm-compaction-simulator sweep CONFIG.json REPORT.jsonl")?;
            let report_path = args
                .get(2)
                .ok_or("usage: lsm-compaction-simulator sweep CONFIG.json REPORT.jsonl")?;
            let config: SweepConfig = read_json(config_path)?;
            let rows = run_sweep(&config)?;
            write_sweep(
                &mut BufWriter::new(File::create(report_path).map_err(io_error)?),
                &rows,
            )?;
        }
        _ => return Err("usage: lsm-compaction-simulator <generate|simulate|sweep> ...".into()),
    }
    Ok(())
}

fn read_json<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, String> {
    serde_json::from_reader(BufReader::new(File::open(path).map_err(io_error)?))
        .map_err(|e| format!("{path}: {e}"))
}
fn io_error(error: io::Error) -> String {
    error.to_string()
}
