use clap::Parser;
use std::{fs, path::PathBuf};
use wasm_capability_runtime::{invoke, CapabilityManifest, Failure, Limits};
#[derive(Parser)]
#[command(about = "Invoke a capability-scoped WASI component using JSON input")]
struct Args {
    #[arg(long)]
    component: PathBuf,
    #[arg(long)]
    input: String,
    #[arg(long)]
    manifest: Option<PathBuf>,
    #[arg(long, default_value_t = 10_000_000)]
    fuel: u64,
    #[arg(long, default_value_t = 67_108_864)]
    memory: usize,
    #[arg(long, default_value_t = 5000)]
    timeout_ms: u64,
}
fn main() {
    let args = Args::parse();
    let manifest = match args.manifest {
        Some(path) => match fs::read(path).and_then(|data| {
            serde_json::from_slice::<CapabilityManifest>(&data).map_err(std::io::Error::other)
        }) {
            Ok(m) => m,
            Err(e) => {
                emit_error(Failure::InvalidInput {
                    message: e.to_string(),
                });
                std::process::exit(2)
            }
        },
        None => CapabilityManifest::default(),
    };
    let limits = Limits {
        fuel: args.fuel,
        memory_bytes: args.memory,
        wall_clock_ms: args.timeout_ms,
    };
    match invoke(&args.component, &manifest, &limits, &args.input) {
        Ok(output) => println!("{output}"),
        Err(error) => {
            emit_error(error);
            std::process::exit(1)
        }
    }
}
fn emit_error(error: Failure) {
    println!("{}", serde_json::json!({"error":error}));
}
