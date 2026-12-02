use clap::Parser;
use serde::Deserialize;
use std::{fs, path::PathBuf};
use wasm_capability_runtime::{
    invoke, CapabilityManifest, Failure, HostCall, HostCallAuthorizer, Limits,
};

#[derive(Parser)]
#[command(about = "Capability-scoped WASI component host")]
struct Args {
    /// Component binary to invoke.
    #[arg(long, required_unless_present_any = ["inspect_manifest", "fixture"])]
    component: Option<PathBuf>,
    /// JSON input passed to the component's run export.
    #[arg(long, requires = "component")]
    input: Option<String>,
    /// Print a normalized manifest and exit.
    #[arg(long, conflicts_with = "fixture")]
    inspect_manifest: Option<PathBuf>,
    /// Execute a JSON sequence of mediated host calls.
    #[arg(long, conflicts_with = "inspect_manifest")]
    fixture: Option<PathBuf>,
    /// Capability policy manifest used for invocation or fixture execution.
    #[arg(long)]
    manifest: Option<PathBuf>,
    #[arg(long, default_value_t = 10_000_000)]
    fuel: u64,
    #[arg(long, default_value_t = 67_108_864)]
    memory: usize,
    #[arg(long, default_value_t = 5000)]
    timeout_ms: u64,
}

#[derive(Deserialize)]
struct Fixture {
    calls: Vec<HostCall>,
}

fn main() {
    let args = Args::parse();
    if let Some(path) = args.inspect_manifest {
        let manifest = match read_manifest(path) {
            Ok(manifest) => manifest,
            Err(error) => fail(error, 2),
        };
        println!("{}", serde_json::to_string_pretty(&manifest).unwrap());
        return;
    }

    let manifest = match args.manifest {
        Some(path) => match read_manifest(path) {
            Ok(manifest) => manifest,
            Err(error) => fail(error, 2),
        },
        None => CapabilityManifest::default(),
    };
    let limits = Limits {
        fuel: args.fuel,
        memory_bytes: args.memory,
        wall_clock_ms: args.timeout_ms,
        ..Limits::default()
    };

    if let Some(path) = args.fixture {
        std::process::exit(run_fixture(path, &manifest, &limits));
    }

    let component = args
        .component
        .expect("clap requires component for invocation");
    let input = args.input.unwrap_or_else(|| "null".into());
    match invoke(&component, &manifest, &limits, &input) {
        Ok(output) => println!(
            "{}",
            serde_json::json!({"result":output.output,"decisions":output.decisions})
        ),
        Err(error) => fail(error, 1),
    }
}

fn read_manifest(path: PathBuf) -> Result<CapabilityManifest, Failure> {
    let data = fs::read(path).map_err(|error| Failure::InvalidInput {
        message: error.to_string(),
    })?;
    serde_json::from_slice(&data).map_err(|error| Failure::InvalidInput {
        message: error.to_string(),
    })
}

fn run_fixture(path: PathBuf, manifest: &CapabilityManifest, limits: &Limits) -> i32 {
    let fixture = match fs::read(path)
        .map_err(|error| error.to_string())
        .and_then(|data| {
            serde_json::from_slice::<Fixture>(&data).map_err(|error| error.to_string())
        }) {
        Ok(fixture) => fixture,
        Err(message) => {
            println!("{}", serde_json::json!({"error":Failure::InvalidInput { message }}));
            return 2;
        }
    };
    let mut authorizer = HostCallAuthorizer::new(manifest, limits);
    let mut remaining_fuel = limits.fuel;
    for call in fixture.calls {
        if remaining_fuel == 0 {
            emit_fixture_error(Failure::FuelExhausted, authorizer.decisions());
            return 1;
        }
        remaining_fuel -= 1;
        let decision = authorizer.authorize(call);
        if !decision.allowed {
            emit_fixture_error(
                Failure::CapabilityDenied {
                    capability: decision.reason.clone(),
                },
                authorizer.decisions(),
            );
            return 1;
        }
    }
    println!(
        "{}",
        serde_json::json!({"result":"ok", "decisions":authorizer.decisions()})
    );
    0
}

fn emit_fixture_error(error: Failure, decisions: &[wasm_capability_runtime::DecisionRecord]) {
    println!(
        "{}",
        serde_json::json!({"error":error, "decisions":decisions})
    );
}

fn fail(error: Failure, code: i32) -> ! {
    println!("{}", serde_json::json!({"error":error}));
    std::process::exit(code)
}
