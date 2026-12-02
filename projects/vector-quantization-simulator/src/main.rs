use std::{
    env, fs,
    io::{self, Read},
};
use vector_quantization_simulator::{evaluate, sweep, Dataset, Quantizer, Sweep};

fn input(path: &str) -> Result<String, String> {
    if path == "-" {
        let mut s = String::new();
        io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| e.to_string())?;
        Ok(s)
    } else {
        fs::read_to_string(path).map_err(|e| e.to_string())
    }
}
fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        return Err("usage: vector-quantization-simulator eval DATASET.json CONFIG.json | sweep DATASET.json SWEEP.json".into());
    }
    let dataset: Dataset = serde_json::from_str(&input(&args[2])?).map_err(|e| e.to_string())?;
    dataset.validate()?;
    let output = match args[1].as_str() {
        "eval" if args.len() == 4 => {
            let q: Quantizer =
                serde_json::from_str(&input(&args[3])?).map_err(|e| e.to_string())?;
            serde_json::to_string(&evaluate(&dataset, q, 10.min(dataset.vectors.len()))?)
                .map_err(|e| e.to_string())?
        }
        "sweep" if args.len() == 4 => {
            let s: Sweep = serde_json::from_str(&input(&args[3])?).map_err(|e| e.to_string())?;
            serde_json::to_string(&sweep(&dataset, &s)?).map_err(|e| e.to_string())?
        }
        _ => return Err("expected eval or sweep with dataset and config paths".into()),
    };
    println!("{output}");
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2);
    }
}
