use gpu_kernel_occupancy_lab::{analyze_launch, DeviceProfile, KernelResources, LaunchConfig};
use serde::Deserialize;
use std::io::{self, BufRead, Write};

#[derive(Deserialize)]
struct Workload {
    device: DeviceProfile,
    kernel: KernelResources,
    candidates: Vec<LaunchConfig>,
    #[serde(default)]
    seed: u64,
}

fn run() -> Result<(), String> {
    let stdin = io::stdin();
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    for (index, line) in stdin.lock().lines().enumerate() {
        let line = line.map_err(|error| error.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let workload: Workload =
            serde_json::from_str(&line).map_err(|error| format!("line {}: {error}", index + 1))?;
        let analyses = workload
            .candidates
            .iter()
            .map(|launch| {
                analyze_launch(&workload.device, &workload.kernel, launch)
                    .map_err(|error| format!("line {}: {error}", index + 1))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let response = serde_json::json!({
            "schema_version": 1,
            "device": workload.device,
            "kernel": workload.kernel,
            "seed": workload.seed,
            "analyses": analyses,
        });
        serde_json::to_writer(&mut stdout, &response).map_err(|error| error.to_string())?;
        writeln!(stdout).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
