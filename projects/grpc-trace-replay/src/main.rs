use grpc_trace_replay::{parse_jsonl, replay, Limits, MockTarget};
use std::env;
use std::fs::File;
use std::io::BufReader;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 2 || args[0] != "replay" {
        return Err("usage: grpc-trace-replay replay TRACE [--max-in-flight N] [--max-payload-bytes N] [--scale-milli N]".into());
    }
    let limits = Limits {
        max_in_flight: option(&args, "--max-in-flight", 32)?,
        max_payload_bytes: option(&args, "--max-payload-bytes", 1_048_576)?,
        time_scale_milli: option(&args, "--scale-milli", 1000)?,
    };
    let records = parse_jsonl(BufReader::new(File::open(&args[1])?), &limits)?;
    let report = replay(&records, limits, &mut MockTarget)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
fn option<T: std::str::FromStr>(
    args: &[String],
    key: &str,
    default: T,
) -> Result<T, Box<dyn std::error::Error>>
where
    T::Err: std::error::Error + 'static,
{
    match args.iter().position(|arg| arg == key) {
        Some(i) => Ok(args.get(i + 1).ok_or("missing option value")?.parse()?),
        None => Ok(default),
    }
}
