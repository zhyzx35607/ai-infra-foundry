use lsm_compaction_planner::{plan, synthetic, Config, Metadata, Policy};
use std::{env, fs, process};

fn usage() -> ! {
    eprintln!("usage: lsm-compaction-planner benchmark|compare <seed> <segments> | plan <metadata.json> <config.json> <policy>");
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
            let metadata: Metadata =
                serde_json::from_str(&fs::read_to_string(&args[2]).unwrap_or_else(|e| {
                    eprintln!("{e}");
                    process::exit(2)
                }))
                .unwrap_or_else(|e| {
                    eprintln!("{e}");
                    process::exit(2)
                });
            let config: Config =
                serde_json::from_str(&fs::read_to_string(&args[3]).unwrap_or_else(|e| {
                    eprintln!("{e}");
                    process::exit(2)
                }))
                .unwrap_or_else(|e| {
                    eprintln!("{e}");
                    process::exit(2)
                });
            let result = plan(&metadata, &config, parse_policy(&args[4])).unwrap_or_else(|e| {
                eprintln!("{e}");
                process::exit(2)
            });
            emit(&result);
        }
        _ => usage(),
    }
}
