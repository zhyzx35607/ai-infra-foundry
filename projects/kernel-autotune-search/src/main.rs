use kernel_autotune_search::{
    replay, synthetic, CandidateConfig, HardwareLimits, Observation, Workload,
};
use std::{
    env,
    fs::File,
    io::{BufRead, BufReader},
    process,
};

fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("{message}");
    process::exit(2)
}

fn main() {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.first().is_some_and(|s| s == "--help" || s == "-h") {
        println!("usage: kernel-autotune-search [--synthetic] [--observations FILE.jsonl] [--seed N] [--budget N]");
        return;
    }
    let mut seed = 7u64;
    let mut budget = 4usize;
    let mut path = None;
    let mut synthetic_mode = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--synthetic" => synthetic_mode = true,
            "--seed" | "--budget" | "--observations" => {
                let key = args[i].clone();
                i += 1;
                let value = args
                    .get(i)
                    .unwrap_or_else(|| fail(format!("missing value for {key}")));
                match key.as_str() {
                    "--seed" => seed = value.parse().unwrap_or_else(|_| fail("invalid seed")),
                    "--budget" => budget = value.parse().unwrap_or_else(|_| fail("invalid budget")),
                    _ => path = Some(value.clone()),
                }
            }
            other => fail(format!("unknown argument {other}")),
        }
        i += 1;
    }
    let (workload, limits, candidates, observations) = if let Some(path) = path {
        let file = File::open(path).unwrap_or_else(|e| fail(e));
        let mut lines = BufReader::new(file).lines();
        let header: serde_json::Value = serde_json::from_str(
            &lines
                .next()
                .unwrap_or_else(|| fail("JSONL file is empty"))
                .unwrap_or_else(|e| fail(e)),
        )
        .unwrap_or_else(|e| fail(e));
        let workload: Workload =
            serde_json::from_value(header["workload"].clone()).unwrap_or_else(|e| fail(e));
        let limits: HardwareLimits =
            serde_json::from_value(header["hardware"].clone()).unwrap_or_else(|e| fail(e));
        let candidates: Vec<CandidateConfig> =
            serde_json::from_value(header["candidates"].clone()).unwrap_or_else(|e| fail(e));
        let mut observations = Vec::new();
        for line in lines {
            let line = line.unwrap_or_else(|e| fail(e));
            if line.trim().is_empty() {
                continue;
            }
            observations
                .push(serde_json::from_str::<Observation>(&line).unwrap_or_else(|e| fail(e)));
        }
        (workload, limits, candidates, observations)
    } else if synthetic_mode || args.is_empty() {
        synthetic()
    } else {
        fail("provide --synthetic or --observations FILE.jsonl")
    };
    let report = replay(&workload, &limits, &candidates, &observations, seed, budget)
        .unwrap_or_else(|e| fail(e));
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
}
