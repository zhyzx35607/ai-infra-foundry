use speculative_decode_sim::{builtin_workload, simulate};
use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    let (model, strategies, default_tokens, default_seed, _) = builtin_workload();
    let mut tokens = default_tokens;
    let mut seed = default_seed;
    let mut replicates = 100;
    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {argument}"))?;
        match argument.as_str() {
            "--tokens" => tokens = value.parse()?,
            "--seed" => seed = value.parse()?,
            "--replicates" => replicates = value.parse()?,
            _ => return Err(format!("unknown argument {argument}").into()),
        }
    }
    let result = simulate(model, &strategies, tokens, seed, replicates)?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
