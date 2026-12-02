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
            let mut text = String::new();
            io::stdin().read_to_string(&mut text).expect("read stdin");
            text
        });
    let mut out = io::stdout().lock();
    for line in moe_routing_simulator::run_cli(&args, &input)? {
        writeln!(out, "{line}")?;
    }
    Ok(())
}
