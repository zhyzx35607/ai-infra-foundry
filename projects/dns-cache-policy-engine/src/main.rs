use dns_cache_policy_engine::{replay_jsonl, Config};
use std::{env, fs, io, io::Read, process};

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<(Option<String>, Config), String> {
    let mut input = None;
    let mut config = Config::default();
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--input" if input.is_none() => input = Some(value),
            "--capacity" => {
                config.capacity = value
                    .parse()
                    .map_err(|error| format!("invalid --capacity: {error}"))?;
            }
            "--max-ttl" => {
                config.max_ttl = value
                    .parse()
                    .map_err(|error| format!("invalid --max-ttl: {error}"))?;
            }
            "--max-negative-ttl" => {
                config.max_negative_ttl = value
                    .parse()
                    .map_err(|error| format!("invalid --max-negative-ttl: {error}"))?;
            }
            "--input" => return Err("--input may only be supplied once".into()),
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    Ok((input, config))
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let (input_path, config) = parse_args(env::args().skip(1))?;
    let input = match input_path.as_deref() {
        Some(path) if path != "-" => fs::read_to_string(path)?,
        _ => {
            let mut input = String::new();
            io::stdin().read_to_string(&mut input)?;
            input
        }
    };
    println!("{}", replay_jsonl(&input, config)?);
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
