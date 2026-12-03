use prefix_kv_cache_planner::{parse_workload, simulate, Policy, MAX_INPUT_BYTES};
use std::{
    env,
    fs::File,
    io::{self, Read},
};

fn read_bounded(mut reader: impl Read) -> io::Result<String> {
    let mut input = String::new();
    reader
        .by_ref()
        .take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_string(&mut input)?;
    Ok(input)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input_path = None;
    let mut policy = Policy::Lru;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => input_path = Some(args.next().ok_or("--input requires a path")?),
            "--policy" => {
                policy = match args.next().as_deref() {
                    Some("lru") => Policy::Lru,
                    Some("cost-aware") => Policy::CostAware,
                    _ => return Err("--policy must be lru or cost-aware".into()),
                }
            }
            "--help" | "-h" => {
                println!("Usage: prefix-kv-cache-planner [--input FILE] [--policy lru|cost-aware]\nReads JSON from stdin when --input is omitted.");
                return Ok(());
            }
            _ => return Err(format!("unknown argument: {arg}").into()),
        }
    }
    let input = if let Some(path) = input_path {
        read_bounded(File::open(path)?)?
    } else {
        read_bounded(io::stdin().lock())?
    };
    let workload = parse_workload(&input)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&simulate(&workload, policy)?)?
    );
    Ok(())
}
