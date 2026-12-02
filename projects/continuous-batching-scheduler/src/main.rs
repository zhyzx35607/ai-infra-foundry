use std::io::{self, Write};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut out = io::stdout().lock();
    for line in continuous_batching_scheduler::run_cli(&args)? {
        writeln!(out, "{line}")?;
    }
    Ok(())
}
