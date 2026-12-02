use jwt_key_rotation_planner::{Analysis, RotationPlan};
use std::{env, fs, process};

fn main() {
    if let Err(error) = run() {
        eprintln!("jwt-key-rotation-planner: {error}");
        process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 || args.len() > 3 {
        return Err("usage: jwt-key-rotation-planner PLAN.json [--json]".into());
    }
    let input = fs::read_to_string(&args[1]).map_err(|e| format!("cannot read plan: {e}"))?;
    let plan: RotationPlan =
        serde_json::from_str(&input).map_err(|e| format!("invalid plan JSON: {e}"))?;
    let analysis = plan.analyze()?;
    if args.get(2).is_some_and(|arg| arg == "--json") {
        println!(
            "{}",
            serde_json::to_string_pretty(&analysis).map_err(|e| e.to_string())?
        );
    } else if analysis.safe {
        println!("Rotation schedule is safe. No findings.");
    } else {
        print_text(&analysis);
    }
    Ok(())
}

fn print_text(analysis: &Analysis) {
    println!("Rotation findings ({})", analysis.findings.len());
    for finding in &analysis.findings {
        println!(
            "{:?} [{}s, {}s) keys={} token_lifetime={}s verifier_refresh={}s clock_skew={}s: {}",
            finding.kind,
            finding.start,
            finding.end,
            finding.key_ids.join(","),
            finding.token_lifetime_seconds,
            finding.verifier_refresh_seconds,
            finding.clock_skew_seconds,
            finding.explanation
        );
    }
}
