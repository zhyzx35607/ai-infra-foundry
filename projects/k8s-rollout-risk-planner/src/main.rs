use k8s_rollout_risk_planner::{compare, simulate, Input, RolloutConfig};
use std::{env, fs, io::{self, Read}, process};

fn main() { if let Err(e) = run() { eprintln!("error: {e}"); process::exit(2); } }

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let reports = if args.first().is_some_and(|arg| arg == "--input") {
        if args.len() != 2 { return Err("usage: k8s-rollout-risk-planner --input FILE".into()); }
        let input: Input = serde_json::from_str(&fs::read_to_string(&args[1])?)?;
        compare(input).map_err(io::Error::other)?
    } else if args.is_empty() {
        let mut source = String::new();
        io::stdin().read_to_string(&mut source)?;
        if source.trim().is_empty() { return Err("provide JSON on stdin or scenario paths".into()); }
        let input: Input = serde_json::from_str(&source)?;
        compare(input).map_err(io::Error::other)?
    } else {
        let mut reports = Vec::with_capacity(args.len());
        for path in args {
            let config: RolloutConfig = serde_json::from_str(&fs::read_to_string(&path)?)?;
            let report = simulate(&config).map_err(|e| io::Error::other(format!("{path}: {e}")))?;
            reports.push(serde_json::json!({"scenario": path, "config": config, "report": report}));
        }
        println!("{}", serde_json::to_string_pretty(&reports)?);
        return Ok(());
    };
    println!("{}", serde_json::to_string_pretty(&reports)?);
    Ok(())
}
