use k8s_rollout_risk_planner::{simulate, RolloutConfig};
use std::{fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut reports = Vec::new();
    let paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if paths.is_empty() {
        return Err("usage: k8s-rollout-risk-planner SCENARIO.json [SCENARIO.json ...]".into());
    }
    for path in paths {
        let config: RolloutConfig = serde_json::from_str(&fs::read_to_string(&path)?)?;
        let report = simulate(&config).map_err(|diagnostics| {
            format!(
                "{}: {}",
                path.display(),
                serde_json::to_string(&diagnostics).unwrap_or_default()
            )
        })?;
        reports.push(serde_json::json!({"scenario": path, "config": config, "report": report}));
    }
    println!("{}", serde_json::to_string_pretty(&reports)?);
    Ok(())
}
