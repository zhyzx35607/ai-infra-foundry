use anyhow::Context;
use clap::{Parser, Subcommand};
use rpc_retry_budget_simulator::{simulate, sweep, Config};
use std::{fs, path::PathBuf};
#[derive(Parser)]
#[command(about = "Deterministic discrete-event simulator for RPC retry policies")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Run {
        #[arg(long)]
        config: Option<PathBuf>,
    },
    Sweep {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long, default_value = "0,0.05,0.1,0.2,0.4,0.6,0.8")]
        failures: String,
    },
    /// Sweep offered load as a multiple of the configured arrival rate.
    LoadSweep {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long, default_value = "0.5,0.75,1,1.25,1.5,2")]
        multipliers: String,
    },
}
fn config(path: Option<PathBuf>) -> anyhow::Result<Config> {
    match path {
        Some(p) => serde_json::from_str(&fs::read_to_string(p)?).context("parse config"),
        None => Ok(Config::default()),
    }
}
fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let report = match cli.command {
        Command::Run { config: path } => serde_json::to_value(simulate(&config(path)?)?)?,
        Command::Sweep {
            config: path,
            failures,
        } => {
            let p = failures
                .split(',')
                .map(|v| v.parse::<f64>().context("parse failure probability"))
                .collect::<anyhow::Result<Vec<_>>>()?;
            serde_json::to_value(sweep(&config(path)?, &p)?)?
        }
        Command::LoadSweep {
            config: path,
            multipliers,
        } => {
            let base = config(path)?;
            let values = multipliers
                .split(',')
                .map(|v| v.parse::<f64>().context("parse load multiplier"))
                .collect::<anyhow::Result<Vec<_>>>()?;
            let mut points = Vec::with_capacity(values.len());
            for multiplier in values {
                if !multiplier.is_finite() || multiplier <= 0.0 {
                    anyhow::bail!("load multipliers must be finite and positive");
                }
                let mut candidate = base.clone();
                candidate.arrival_interval_seconds /= multiplier;
                let metrics = simulate(&candidate)?;
                let retry_storm_threshold =
                    metrics.amplification > candidate.max_attempts as f64 * 0.75;
                points.push(serde_json::json!({
                    "load_multiplier": multiplier,
                    "metrics": metrics,
                    "overload_threshold": metrics.overload,
                    "retry_storm_threshold": retry_storm_threshold,
                }));
            }
            serde_json::to_value(points)?
        }
    };
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
