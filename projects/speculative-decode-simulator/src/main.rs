use clap::Parser;
use speculative_decode_simulator::{simulate, Config};
use std::{
    fs,
    io::{self, Read},
};

#[derive(Parser)]
#[command(about = "Seeded virtual-time speculative decoding cost simulator")]
struct Cli {
    /// JSON scenario file; stdin is used when omitted.
    #[arg(short, long)]
    input: Option<String>,
    /// Comma-separated uniform acceptance probabilities to compare.
    #[arg(long, conflicts_with_all = ["sweep_draft_lengths", "sweep_acceptance_distributions"])]
    sweep_acceptance: Option<String>,
    /// Comma-separated draft lengths to compare.
    #[arg(long, conflicts_with = "sweep_acceptance_distributions")]
    sweep_draft_lengths: Option<String>,
    /// JSON array of per-position acceptance distributions to compare.
    #[arg(long)]
    sweep_acceptance_distributions: Option<String>,
}

fn parse_points<T: std::str::FromStr>(source: &str, name: &str) -> Result<Vec<T>, String> {
    if source.trim().is_empty() {
        return Err(format!("{name} sweep cannot be empty"));
    }
    let values = source
        .split(',')
        .map(|v| {
            v.trim()
                .parse::<T>()
                .map_err(|_| format!("invalid {name} value: {v}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(values)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let mut source = String::new();
    if let Some(path) = cli.input {
        source = fs::read_to_string(path)?;
    } else {
        io::stdin().read_to_string(&mut source)?;
    }
    let config: Config = if source.trim().is_empty() {
        Config::default()
    } else {
        serde_json::from_str(&source)?
    };
    let results = if let Some(points) = cli.sweep_acceptance {
        parse_points::<f64>(&points, "acceptance probability")?
            .into_iter()
            .map(|p| {
                let mut c = config.clone();
                c.acceptance_probability = p;
                c.acceptance_distribution.clear();
                simulate(&c)
            })
            .collect::<Result<Vec<_>, _>>()?
    } else if let Some(points) = cli.sweep_draft_lengths {
        parse_points::<usize>(&points, "draft length")?
            .into_iter()
            .map(|n| {
                let mut c = config.clone();
                c.draft_length = n;
                c.acceptance_distribution.clear();
                simulate(&c)
            })
            .collect::<Result<Vec<_>, _>>()?
    } else if let Some(source) = cli.sweep_acceptance_distributions {
        let distributions: Vec<Vec<f64>> = serde_json::from_str(&source)?;
        if distributions.is_empty() {
            return Err("acceptance distribution sweep cannot be empty".into());
        }
        distributions
            .into_iter()
            .map(|distribution| {
                let mut c = config.clone();
                c.acceptance_distribution = distribution;
                simulate(&c)
            })
            .collect::<Result<Vec<_>, _>>()?
    } else {
        vec![simulate(&config)?]
    };
    println!("{}", serde_json::to_string_pretty(&results)?);
    Ok(())
}
