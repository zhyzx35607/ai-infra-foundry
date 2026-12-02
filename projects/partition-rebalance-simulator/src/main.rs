use partition_rebalance_simulator::{generated, simulate, Strategy, Workload};
use std::{
    env, fs,
    io::{self, Read},
    process,
};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let mut input_path = None;
    let mut partitions = 12usize;
    let mut consumers = 3usize;
    let mut seed = 1u64;
    let mut strategies = vec![Strategy::Range, Strategy::RoundRobin, Strategy::Sticky];
    let mut index = 0;

    while index < arguments.len() {
        let flag = &arguments[index];
        let value = arguments
            .get(index + 1)
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--input" => input_path = Some(value.clone()),
            "--partitions" => partitions = value.parse()?,
            "--consumers" => consumers = value.parse()?,
            "--seed" => seed = value.parse()?,
            "--strategy" => {
                strategies = match value.as_str() {
                    "range" => vec![Strategy::Range],
                    "round_robin" => vec![Strategy::RoundRobin],
                    "sticky" => vec![Strategy::Sticky],
                    "all" => vec![Strategy::Range, Strategy::RoundRobin, Strategy::Sticky],
                    _ => return Err(format!("unknown strategy {value}").into()),
                }
            }
            _ => return Err(format!("unknown option {flag}").into()),
        }
        index += 2;
    }

    let input = if let Some(path) = input_path {
        fs::read_to_string(path)?
    } else {
        let mut input = String::new();
        io::stdin().read_to_string(&mut input)?;
        input
    };
    let workload = if input.trim().is_empty() {
        generated(partitions, consumers, seed)
    } else {
        serde_json::from_str::<Workload>(&input)?
    };

    let reports = strategies
        .into_iter()
        .map(|strategy| simulate(&workload, strategy))
        .collect::<Result<Vec<_>, _>>()?;
    println!("{}", serde_json::to_string(&reports)?);
    Ok(())
}
