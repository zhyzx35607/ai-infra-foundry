use attention_numerics::{analyze, synthetic, Workload};
use std::{env, fs, process};
fn main() {
    if let Err(e) = run() {
        eprintln!("attention-numerics: {e}");
        process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let mut input = None;
    let mut output = None;
    let mut use_synthetic = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--synthetic" => use_synthetic = true,
            "--input" => input = Some(args.next().ok_or("--input requires a path")?),
            "--output" => output = Some(args.next().ok_or("--output requires a path")?),
            "--help" | "-h" => {
                println!("Usage: attention-numerics [--synthetic | --input workload.json] [--output report.json]\nInput schema: Workload JSON; bounded to sequence 512, head_dim 128, heads/batch 16, 128 cases.");
                return Ok(());
            }
            _ => return Err(format!("unknown argument {a}").into()),
        }
    }
    if use_synthetic == input.is_some() {
        return Err("choose exactly one of --synthetic or --input".into());
    }
    let w: Workload = if use_synthetic {
        synthetic()
    } else {
        serde_json::from_slice(&fs::read(input.unwrap())?)?
    };
    let report = analyze(&w)?;
    let json = serde_json::to_string_pretty(&report)? + "\n";
    if let Some(path) = output {
        fs::write(path, json)?
    } else {
        print!("{json}")
    }
    if !report.passed {
        process::exit(1)
    }
    Ok(())
}
