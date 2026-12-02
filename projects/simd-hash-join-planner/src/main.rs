use simd_hash_join_planner::{plan, Input};
use std::{env, fs, process};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("plan") => {
            let path = args
                .next()
                .ok_or("usage: simd-hash-join-planner plan <input.json>")?;
            if args.next().is_some() {
                return Err("unexpected extra argument".into());
            }
            let input: Input = serde_json::from_slice(&fs::read(path)?)?;
            println!("{}", serde_json::to_string_pretty(&plan(&input)?)?);
        }
        Some("sweep") => {
            let seed: u64 = args.next().unwrap_or_else(|| "612".into()).parse()?;
            if args.next().is_some() {
                return Err("usage: simd-hash-join-planner sweep [seed]".into());
            }
            let mut state = seed;
            let mut rows = Vec::new();
            for (skew, cardinality, budget) in [
                (0.0001_f64, 80_000_u64, 64_000_000_u64),
                (0.08, 80_000, 8_000_000),
                (0.0001, 5_000, 8_000_000),
                (0.0001, 80_000, 1_000_000),
            ] {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                let left_rows = 90_000 + state % 20_001;
                let left_distinct = cardinality.min(left_rows);
                let input = Input {
                    schema_version: 1,
                    left: simd_hash_join_planner::Relation {
                        rows: left_rows,
                        row_width_bytes: 64,
                        key_width_bytes: 8,
                        distinct_keys: left_distinct,
                        max_key_fraction: skew.max(1.0 / left_distinct as f64),
                    },
                    right: simd_hash_join_planner::Relation {
                        rows: 300_000,
                        row_width_bytes: 48,
                        key_width_bytes: 8,
                        distinct_keys: cardinality,
                        max_key_fraction: skew.max(1.0 / cardinality as f64),
                    },
                    hardware: simd_hash_join_planner::Hardware {
                        memory_budget_bytes: budget,
                        hash_entry_overhead_bytes: 16,
                        simd_lanes: 8,
                        cycles_per_row: 4.0,
                        memory_bandwidth_bytes_per_cycle: 32.0,
                        spill_bandwidth_bytes_per_cycle: 4.0,
                        compare_cycles_per_row: 2.0,
                    },
                };
                rows.push(serde_json::json!({"seed":seed,"left_rows":left_rows,"skew":skew,"distinct_keys":cardinality,"memory_budget_bytes":budget,"plan":plan(&input)?}));
            }
            println!("{}", serde_json::to_string_pretty(&rows)?);
        }
        _ => return Err("usage: simd-hash-join-planner <plan <input.json> | sweep [seed]>".into()),
    }
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("simd-hash-join-planner: {error}");
        process::exit(2);
    }
}
