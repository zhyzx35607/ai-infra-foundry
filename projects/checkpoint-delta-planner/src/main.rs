use checkpoint_delta_planner::{
    compare_snapshots, load_delta, verify_reconstruction, DeltaManifest, PlannerConfig,
};
use std::env;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run(env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("checkpoint-delta-planner: {error}");
            ExitCode::from(2)
        }
    }
}

fn run(arguments: Vec<String>) -> Result<(), String> {
    let Some(command) = arguments.first().map(String::as_str) else {
        return Err(usage());
    };
    match command {
        "compare" => compare(&arguments[1..]),
        "verify" => verify(&arguments[1..]),
        "--help" | "-h" | "help" => {
            println!("{}", usage());
            Ok(())
        }
        _ => Err(usage()),
    }
}

fn usage() -> String {
    "usage:\n  checkpoint-delta-planner compare BASE CURRENT --chunk-size BYTES --compression-ratio RATIO --storage-bandwidth BYTES_PER_SEC [--transfer-bandwidth BYTES_PER_SEC] --restore-bandwidth BYTES_PER_SEC [--output PATH]\n  checkpoint-delta-planner verify BASE CURRENT DELTA".into()
}

fn compare(arguments: &[String]) -> Result<(), String> {
    if arguments.len() < 2 {
        return Err(usage());
    }
    let base = Path::new(&arguments[0]);
    let target = Path::new(&arguments[1]);
    let mut chunk_size = None;
    let mut compression_ratio = None;
    let mut storage_bandwidth = None;
    let mut transfer_bandwidth = None;
    let mut restore_bandwidth = None;
    let mut output = None;
    let mut index = 2;
    while index < arguments.len() {
        let flag = arguments[index].as_str();
        let value = arguments
            .get(index + 1)
            .ok_or_else(|| format!("missing value for {flag}\n{}", usage()))?;
        match flag {
            "--chunk-size" => {
                chunk_size = Some(parse_positive_u64(flag, value)?);
            }
            "--compression-ratio" => {
                compression_ratio = Some(
                    value
                        .parse::<f64>()
                        .map_err(|_| format!("invalid {flag} value {value:?}"))?,
                );
            }
            "--storage-bandwidth" => {
                storage_bandwidth = Some(parse_positive_u64(flag, value)?);
            }
            "--transfer-bandwidth" => {
                transfer_bandwidth = Some(parse_positive_u64(flag, value)?);
            }
            "--restore-bandwidth" => {
                restore_bandwidth = Some(parse_positive_u64(flag, value)?);
            }
            "--output" => {
                if output.replace(value.as_str()).is_some() {
                    return Err("--output may be specified only once".into());
                }
            }
            _ => return Err(format!("unknown option {flag:?}\n{}", usage())),
        }
        index += 2;
    }
    let storage_bandwidth_bytes_per_s =
        storage_bandwidth.ok_or_else(|| "--storage-bandwidth is required".to_string())?;
    let config = PlannerConfig {
        chunk_size: chunk_size.ok_or_else(|| "--chunk-size is required".to_string())?,
        compression_ratio: compression_ratio
            .ok_or_else(|| "--compression-ratio is required".to_string())?,
        storage_bandwidth_bytes_per_s,
        transfer_bandwidth_bytes_per_s: transfer_bandwidth.unwrap_or(storage_bandwidth_bytes_per_s),
        restore_bandwidth_bytes_per_s: restore_bandwidth
            .ok_or_else(|| "--restore-bandwidth is required".to_string())?,
    };
    let delta = compare_snapshots(base, target, config)?;
    write_delta(&delta, output.map(Path::new))
}

fn parse_positive_u64(flag: &str, value: &str) -> Result<u64, String> {
    let parsed = value
        .parse::<u64>()
        .map_err(|_| format!("invalid {flag} value {value:?}"))?;
    if parsed == 0 {
        return Err(format!("{flag} must be positive"));
    }
    Ok(parsed)
}

fn write_delta(delta: &DeltaManifest, output_path: Option<&Path>) -> Result<(), String> {
    match output_path {
        Some(path) => {
            let file =
                File::create(path).map_err(|error| format!("{}: {error}", path.display()))?;
            write_json(file, delta)
        }
        None => write_json(io::stdout().lock(), delta),
    }
}

fn write_json<W: Write>(mut writer: W, delta: &DeltaManifest) -> Result<(), String> {
    serde_json::to_writer(&mut writer, delta).map_err(|error| error.to_string())?;
    writeln!(writer).map_err(|error| error.to_string())
}

fn verify(arguments: &[String]) -> Result<(), String> {
    if arguments.len() != 3 {
        return Err(usage());
    }
    let base = Path::new(&arguments[0]);
    let target = Path::new(&arguments[1]);
    let delta_path = Path::new(&arguments[2]);
    let delta = load_delta(delta_path)?;
    verify_reconstruction(base, target, delta_path)?;
    let report = serde_json::json!({
        "verified": true,
        "base_snapshot_id": delta.base_snapshot_id,
        "target_snapshot_id": delta.target_snapshot_id,
        "reconstructed_bytes": delta.summary.restore_bytes,
    });
    serde_json::to_writer_pretty(io::stdout().lock(), &report)
        .map_err(|error| error.to_string())?;
    println!();
    Ok(())
}
