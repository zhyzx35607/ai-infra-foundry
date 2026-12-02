use raft_read_index_sim::run_jsonl;
use std::io::{self, Read, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let mut output = io::stdout().lock();
    for line in run_jsonl(&input)? {
        writeln!(output, "{line}")?;
    }
    Ok(())
}
