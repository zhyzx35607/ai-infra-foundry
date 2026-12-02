use serde::Serialize;
use sparse_checkpoint_planner::{
    estimate_access, plan_layout, AccessPattern, Encoding, Entry, LayoutConfig, SparseTensor,
};
use std::{collections::BTreeSet, env, process};

#[derive(Debug)]
struct Options {
    seed: u64,
    rows: u32,
    cols: u32,
    nnz: usize,
    distribution: String,
    block_bytes: Vec<u64>,
    shard_limit: u64,
}

#[derive(Serialize)]
struct Candidate {
    config: LayoutConfig,
    plan: sparse_checkpoint_planner::LayoutPlan,
    accesses: Vec<AccessReport>,
}

#[derive(Serialize)]
struct AccessReport {
    pattern: AccessPattern,
    estimate: sparse_checkpoint_planner::AccessEstimate,
}

#[derive(Serialize)]
struct Sweep {
    seed: u64,
    distribution: String,
    rows: u32,
    cols: u32,
    nnz: usize,
    candidates: Vec<Candidate>,
}

fn usage() -> &'static str {
    "usage: sparse-checkpoint-planner [--seed N] [--rows N] [--cols N] [--nnz N] [--distribution uniform|banded|hot-rows] [--block-bytes N,...] [--shard-limit N]"
}

fn parse_options() -> Result<Option<Options>, String> {
    let mut options = Options {
        seed: 7,
        rows: 128,
        cols: 128,
        nnz: 512,
        distribution: "uniform".into(),
        block_bytes: vec![256, 1024, 4096],
        shard_limit: 16 * 1024,
    };
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("{}", usage());
            return Ok(None);
        }
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {arg}\n{}", usage()))?;
        match arg.as_str() {
            "--seed" => options.seed = value.parse().map_err(|_| "invalid seed".to_string())?,
            "--rows" => options.rows = value.parse().map_err(|_| "invalid rows".to_string())?,
            "--cols" => options.cols = value.parse().map_err(|_| "invalid cols".to_string())?,
            "--nnz" => options.nnz = value.parse().map_err(|_| "invalid nnz".to_string())?,
            "--distribution" => options.distribution = value,
            "--block-bytes" => {
                options.block_bytes = value
                    .split(',')
                    .map(|part| {
                        part.parse::<u64>()
                            .map_err(|_| "invalid block size".to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()?;
            }
            "--shard-limit" => {
                options.shard_limit = value
                    .parse()
                    .map_err(|_| "invalid shard limit".to_string())?
            }
            _ => return Err(format!("unknown option {arg}\n{}", usage())),
        }
    }
    if options.rows == 0 || options.cols == 0 {
        return Err("rows and cols must be positive".into());
    }
    if options.nnz > (options.rows as usize).saturating_mul(options.cols as usize) {
        return Err("nnz exceeds tensor capacity".into());
    }
    if options.block_bytes.is_empty()
        || options.block_bytes.contains(&0)
        || options.shard_limit == 0
    {
        return Err("block sizes and shard limit must be positive".into());
    }
    if !["uniform", "banded", "hot-rows"].contains(&options.distribution.as_str()) {
        return Err("distribution must be uniform, banded, or hot-rows".into());
    }
    Ok(Some(options))
}

fn next_random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

fn synthetic(options: &Options) -> Vec<Entry> {
    let mut state = options.seed;
    let mut coordinates = BTreeSet::new();
    let rows = u64::from(options.rows);
    let cols = u64::from(options.cols);
    while coordinates.len() < options.nnz {
        let random = next_random(&mut state);
        let (row, col) = match options.distribution.as_str() {
            "banded" => {
                let row = random % rows;
                let center = row * cols / rows;
                let offset = (next_random(&mut state) % nine(cols)) as i64;
                let col = (center as i64 + offset - 4).rem_euclid(cols as i64) as u64;
                (row, col)
            }
            "hot-rows" => {
                let hot_count = (rows / 8).max(1);
                let row = if !random.is_multiple_of(4) {
                    random % hot_count
                } else {
                    random % rows
                };
                (row, next_random(&mut state) % cols)
            }
            _ => (random % rows, next_random(&mut state) % cols),
        };
        coordinates.insert((row as u32, col as u32));
    }
    coordinates
        .into_iter()
        .map(|(row, col)| Entry {
            row,
            col,
            value: ((row as f32 * 0.125) - (col as f32 * 0.0625)),
        })
        .collect()
}

fn nine(value: u64) -> u64 {
    value.min(9)
}

fn run(options: Options) -> Result<(), String> {
    let entries = synthetic(&options);
    let tensor =
        SparseTensor::from_coo(options.rows, options.cols, entries).map_err(|e| e.to_string())?;
    let row_end = options.rows;
    let col_end = options.cols;
    let accesses = [
        AccessPattern {
            row_start: 0,
            row_end,
            col_start: 0,
            col_end,
        },
        AccessPattern {
            row_start: 0,
            row_end: (options.rows / 8).max(1),
            col_start: 0,
            col_end: (options.cols / 8).max(1),
        },
    ];
    let mut candidates = Vec::new();
    for encoding in [Encoding::Coo, Encoding::Csr] {
        for &block_bytes in &options.block_bytes {
            let config = LayoutConfig {
                encoding,
                block_bytes,
                shard_byte_limit: options.shard_limit,
            };
            let plan = plan_layout(&tensor, config).map_err(|e| e.to_string())?;
            let estimates = accesses
                .iter()
                .cloned()
                .map(|pattern| {
                    let estimate =
                        estimate_access(&tensor, &plan, pattern).map_err(|e| e.to_string())?;
                    Ok(AccessReport { pattern, estimate })
                })
                .collect::<Result<Vec<_>, String>>()?;
            candidates.push(Candidate {
                config,
                plan,
                accesses: estimates,
            });
        }
    }
    let output = Sweep {
        seed: options.seed,
        distribution: options.distribution,
        rows: options.rows,
        cols: options.cols,
        nnz: tensor.nnz(),
        candidates,
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&output).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn main() {
    match parse_options() {
        Ok(Some(options)) => {
            if let Err(error) = run(options) {
                eprintln!("error: {error}");
                process::exit(2);
            }
        }
        Ok(None) => {}
        Err(error) => {
            eprintln!("error: {error}");
            process::exit(2);
        }
    }
}
