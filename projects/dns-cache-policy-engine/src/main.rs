use dns_cache_policy_engine::{replay_jsonl, Config};
use std::{
    env, fs,
    io::{self, Read},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let value = |flag: &str, default: &str| -> Result<String, Box<dyn std::error::Error>> {
        Ok(args
            .windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].clone())
            .unwrap_or_else(|| default.into()))
    };
    let input = if let Some(path) = args.windows(2).find(|pair| pair[0] == "--input") {
        fs::read_to_string(&path[1])?
    } else {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text)?;
        text
    };
    let config = Config {
        capacity: value("--capacity", "1024")?.parse()?,
        max_ttl: value("--max-ttl", "86400")?.parse()?,
        max_negative_ttl: value("--max-negative-ttl", "3600")?.parse()?,
    };
    println!("{}", replay_jsonl(&input, config)?);
    Ok(())
}
