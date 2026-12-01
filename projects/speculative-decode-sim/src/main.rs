use serde::Deserialize;
use speculative_decode_sim::{builtin_workload, simulate_workload, Workload};
use std::{
    error::Error,
    io::{self, BufRead},
};

#[derive(Deserialize)]
#[serde(untagged)]
enum Input {
    Workload(Workload),
    Sweep(Sweep),
}
#[derive(Deserialize)]
struct Sweep {
    base: Workload,
    draft_lengths: Vec<usize>,
    acceptance_probabilities: Vec<f64>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--input") {
        let path = args.get(1).ok_or("--input requires a JSON file path")?;
        let input: Input = serde_json::from_reader(std::fs::File::open(path)?)?;
        let workloads = match input {
            Input::Workload(w) => vec![w],
            Input::Sweep(s) => expand_sweep(s)?,
        };
        for w in workloads {
            println!("{}", serde_json::to_string(&simulate_workload(w)?)?);
        }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--jsonl") {
        for line in io::stdin().lock().lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let input: Input = serde_json::from_str(&line)?;
            let workloads = match input {
                Input::Workload(w) => vec![w],
                Input::Sweep(s) => expand_sweep(s)?,
            };
            for w in workloads {
                println!("{}", serde_json::to_string(&simulate_workload(w)?)?);
            }
        }
        return Ok(());
    }
    let (model, strategies, tokens, seed, _) = builtin_workload();
    let mut workload = Workload {
        tokens,
        version: 1,
        seed,
        replicates: 100,
        model,
        strategies,
    };
    let mut i = 0;
    while i < args.len() {
        let name = &args[i];
        let value = args.get(i + 1).ok_or("missing argument value")?;
        match name.as_str() {
            "--tokens" => workload.tokens = value.parse()?,
            "--seed" => workload.seed = value.parse()?,
            "--replicates" => workload.replicates = value.parse()?,
            _ => return Err(format!("unknown argument {name}").into()),
        };
        i += 2;
    }
    println!("{}", serde_json::to_string(&simulate_workload(workload)?)?);
    Ok(())
}

fn expand_sweep(sweep: Sweep) -> Result<Vec<Workload>, Box<dyn Error>> {
    if sweep.draft_lengths.is_empty()
        || sweep.acceptance_probabilities.is_empty()
        || sweep
            .draft_lengths
            .len()
            .saturating_mul(sweep.acceptance_probabilities.len())
            > 100
    {
        return Err("sweep must contain 1 to 100 configurations".into());
    }
    let mut workloads =
        Vec::with_capacity(sweep.draft_lengths.len() * sweep.acceptance_probabilities.len());
    for draft_length in sweep.draft_lengths {
        for &acceptance_probability in &sweep.acceptance_probabilities {
            let mut workload = sweep.base.clone();
            workload.strategies = vec![speculative_decode_sim::Strategy {
                draft_length,
                acceptance_probability,
            }];
            workloads.push(workload);
        }
    }
    Ok(workloads)
}
