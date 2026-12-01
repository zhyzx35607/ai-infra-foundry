use kv_trace_replay::{
    parse_jsonl, replay, sweep, synthetic, AllocationPolicy, ModelGeometry, SimConfig,
};
use std::env;
use std::fs::File;
use std::io::{BufReader, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("replay") if args.len() >= 2 => {
            let trace = parse_jsonl(BufReader::new(File::open(&args[1])?))?;
            let config = SimConfig {
                block_size_tokens: option(&args, "--block-size", 16)?,
                max_blocks: option(&args, "--max-blocks", 1024)?,
                max_requests: option(&args, "--max-requests", usize::MAX)?,
                allocation_policy: policy(&args)?,
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&replay(&trace, &config)?)?
            );
        }
        Some("sweep") if args.len() >= 2 => {
            let trace = parse_jsonl(BufReader::new(File::open(&args[1])?))?;
            let capacities: Vec<u64> = option_string(&args, "--capacities", "64,128,256,512,1024")?
                .split(',')
                .map(str::parse)
                .collect::<Result<_, _>>()?;
            let config = SimConfig {
                block_size_tokens: option(&args, "--block-size", 16)?,
                max_blocks: 0,
                max_requests: option(&args, "--max-requests", usize::MAX)?,
                allocation_policy: policy(&args)?,
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&sweep(&trace, &config, &capacities)?)?
            );
        }
        Some("generate") if args.len() >= 2 => {
            let trace = synthetic(
                option(&args, "--seed", 1)?,
                option(&args, "--count", 100)?,
                ModelGeometry {
                    layers: option(&args, "--layers", 32)?,
                    kv_heads: option(&args, "--kv-heads", 8)?,
                    head_dim: option(&args, "--head-dim", 128)?,
                    bytes_per_element: 2,
                },
            );
            let mut file = File::create(&args[1])?;
            writeln!(
                file,
                "{{\"type\":\"model\",\"model\":{}}}",
                serde_json::to_string(&trace.model)?
            )?;
            for request in trace.requests {
                writeln!(file, "{}", serde_json::to_string(&request)?)?;
            }
        }
        _ => return Err(
            "usage: kv-trace-replay <replay TRACE|sweep TRACE|generate OUTPUT> [--option VALUE]"
                .into(),
        ),
    }
    Ok(())
}

fn option<T: std::str::FromStr>(
    args: &[String],
    name: &str,
    default: T,
) -> Result<T, Box<dyn std::error::Error>>
where
    T::Err: std::error::Error + 'static,
{
    match args.iter().position(|arg| arg == name) {
        Some(index) => Ok(args.get(index + 1).ok_or("missing option value")?.parse()?),
        None => Ok(default),
    }
}

fn option_string<'a>(
    args: &'a [String],
    name: &str,
    default: &'a str,
) -> Result<&'a str, Box<dyn std::error::Error>> {
    match args.iter().position(|arg| arg == name) {
        Some(index) => Ok(args.get(index + 1).ok_or("missing option value")?),
        None => Ok(default),
    }
}

fn policy(args: &[String]) -> Result<AllocationPolicy, Box<dyn std::error::Error>> {
    match option_string(args, "--policy", "per-request")? {
        "per-request" => Ok(AllocationPolicy::PerRequest),
        "global" => Ok(AllocationPolicy::Global),
        _ => Err("--policy must be per-request or global".into()),
    }
}
