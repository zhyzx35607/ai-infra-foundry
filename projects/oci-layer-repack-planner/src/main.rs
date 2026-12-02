use oci_layer_repack_planner::{plan, read_input, Limits, Options};
use std::fs::File;
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut input_path = None;
    let mut options = Options::default();
    let mut limits = Limits::default();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next().unwrap_or_else(|| {
                eprintln!("missing value for {arg}");
                std::process::exit(2)
            })
        };
        match arg.as_str() {
            "--input" => input_path = Some(PathBuf::from(value())),
            "--max-input-bytes" => limits.max_input_bytes = parse(&value()),
            "--max-files" => limits.max_files = parse(&value()),
            "--max-layers" => options.max_layers = parse(&value()),
            "--max-layer-bytes" => options.max_layer_bytes = parse(&value()),
            "--size-weight" => options.weights.size = parse(&value()),
            "--churn-weight" => options.weights.churn = parse(&value()),
            "--reuse-weight" => options.weights.reuse = parse(&value()),
            "--help" | "-h" => {
                println!("Usage: oci-layer-repack-planner --input FILE [--max-layer-bytes N] [--max-layers N] [--size-weight F --churn-weight F --reuse-weight F]");
                return;
            }
            _ => {
                eprintln!("unknown argument {arg}");
                std::process::exit(2);
            }
        }
    }
    let Some(path) = input_path else {
        eprintln!("--input is required");
        std::process::exit(2);
    };
    let result = File::open(path)
        .map_err(|e| e.to_string())
        .and_then(|f| read_input(f, &limits))
        .and_then(|i| plan(&i, &options, &limits));
    match result {
        Ok(report) => println!(
            "{}",
            serde_json::to_string(&report).expect("report serialization")
        ),
        Err(e) => {
            eprintln!("oci-layer-repack-planner: {e}");
            std::process::exit(1);
        }
    }
}
fn parse<T: std::str::FromStr>(s: &str) -> T {
    s.parse().unwrap_or_else(|_| {
        eprintln!("invalid numeric value {s:?}");
        std::process::exit(2)
    })
}
