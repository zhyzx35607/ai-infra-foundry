use http_retry_amplification_sim::run_cli;
use std::{
    fs,
    io::{self, Read, Write},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let input = args
        .windows(2)
        .find(|w| w[0] == "--input")
        .map(|w| fs::read_to_string(&w[1]))
        .transpose()?
        .unwrap_or_else(|| {
            let mut input = String::new();
            io::stdin().read_to_string(&mut input).expect("read stdin");
            input
        });
    let stdout = io::stdout();
    for line in run_cli(&args, &input)? {
        writeln!(stdout.lock(), "{line}")?;
    }
    Ok(())
}
