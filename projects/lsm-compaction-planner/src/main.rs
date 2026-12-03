use lsm_compaction_planner::{
    evaluate, plan, simulate, sweep, synthetic, CompactionPolicy, Config, LsmPolicy, LsmScenario,
    Metadata, Policy, Scenario,
};
use std::{env, fs, process};

fn usage() -> ! {
    eprintln!("usage: lsm-compaction-planner benchmark|compare <seed> <segments> | plan <metadata.json> <config.json> <policy> | evaluate <scenario.json> <leveled|tiered> | sweep <scenario.json> <ratio,...> | compare-lsm <lsm-scenario.json> | sweep-lsm <lsm-scenario.json> <ratio,...>");
    process::exit(2);
}
fn parse_policy(value: &str) -> Policy {
    match value {
        "size_tiered" => Policy::SizeTiered,
        "leveled" => Policy::Leveled,
        "tombstone_first" => Policy::TombstoneFirst,
        _ => usage(),
    }
}
fn emit<T: serde::Serialize>(value: &T) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).expect("serialize output")
    );
}
fn main() {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("benchmark" | "compare") if args.len() == 4 => {
            let seed = args[2].parse().unwrap_or_else(|_| usage());
            let count = args[3].parse().unwrap_or_else(|_| usage());
            if count > 10_000 {
                eprintln!("segments must be at most 10000");
                process::exit(2);
            }
            let metadata = synthetic(seed, count);
            let config = Config {
                byte_budget: 500_000,
                max_concurrent: 8,
                starvation_limit: 80,
                tombstone_reclaim_percent: 100,
                fanout: 4,
                level_capacities: Default::default(),
            };
            let mut results = Vec::new();
            for policy in [Policy::Leveled, Policy::SizeTiered, Policy::TombstoneFirst] {
                results
                    .push(plan(&metadata, &config, policy).expect("generated metadata is valid"));
            }
            emit(
                &serde_json::json!({"seed":seed,"segments_per_level":count,"config":config,"results":results}),
            );
        }
        Some("plan") if args.len() == 5 => {
            let metadata: Metadata = read_json(&args[2]);
            let config: Config = read_json(&args[3]);
            let result = plan(&metadata, &config, parse_policy(&args[4])).unwrap_or_else(|e| {
                eprintln!("{e}");
                process::exit(2)
            });
            emit(&result);
        }
        Some("evaluate") if args.len() == 4 => {
            let scenario: Scenario = read_json(&args[2]);
            let policy = match args[3].as_str() {
                "leveled" => CompactionPolicy::Leveled,
                "tiered" => CompactionPolicy::Tiered,
                _ => usage(),
            };
            emit(&evaluate(&scenario, policy).unwrap_or_else(|e| {
                eprintln!("{e}");
                process::exit(2)
            }));
        }
        Some("sweep") if args.len() == 4 => {
            let scenario: Scenario = read_json(&args[2]);
            let ratios: Vec<u32> = args[3]
                .split(',')
                .map(|s| s.parse().unwrap_or_else(|_| usage()))
                .collect();
            emit(&sweep(&scenario, &ratios).unwrap_or_else(|e| {
                eprintln!("{e}");
                process::exit(2)
            }));
        }
        Some("compare-lsm") if args.len() == 3 => {
            let scenario: LsmScenario = read_json(&args[2]);
            let leveled = simulate(&scenario, LsmPolicy::Leveled).unwrap_or_else(|e| {
                eprintln!("{e}");
                process::exit(2)
            });
            let tiered = simulate(&scenario, LsmPolicy::Tiered).unwrap_or_else(|e| {
                eprintln!("{e}");
                process::exit(2)
            });
            emit(&serde_json::json!({
                "scenario": scenario,
                "results": [leveled, tiered]
            }));
        }
        Some("sweep-lsm") if args.len() == 4 => {
            let scenario: LsmScenario = read_json(&args[2]);
            let ratios: Vec<u32> = args[3]
                .split(',')
                .map(|value| value.parse().unwrap_or_else(|_| usage()))
                .collect();
            if ratios.is_empty() || ratios.len() > 64 {
                eprintln!("LSM sweep must contain 1..=64 ratios");
                process::exit(2);
            }
            let mut results = Vec::with_capacity(ratios.len() * 2);
            for ratio in ratios {
                let mut candidate = scenario.clone();
                candidate.size_ratio = ratio;
                for policy in [LsmPolicy::Leveled, LsmPolicy::Tiered] {
                    let plan = simulate(&candidate, policy).unwrap_or_else(|e| {
                        eprintln!("{e}");
                        process::exit(2)
                    });
                    results.push(serde_json::json!({
                        "size_ratio": ratio,
                        "policy": policy,
                        "plan": plan
                    }));
                }
            }
            emit(&serde_json::json!({
                "scenario": scenario,
                "results": results
            }));
        }
        _ => usage(),
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &str) -> T {
    if fs::metadata(path)
        .map(|m| m.len() > 1_048_576)
        .unwrap_or(false)
    {
        eprintln!("input JSON exceeds 1 MiB");
        process::exit(2);
    }
    serde_json::from_str(&fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("{e}");
        process::exit(2)
    }))
    .unwrap_or_else(|e| {
        eprintln!("{e}");
        process::exit(2)
    })
}
