use prompt_prefix_automaton::{replay, Operation};
use std::{
    env,
    fs::File,
    io::{BufRead, BufReader},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let workload = match (args.next(), args.next()) {
        (Some(flag), Some(path)) if flag == "--workload" && args.next().is_none() => path,
        _ => return Err("usage: prompt-prefix-automaton --workload PATH".into()),
    };
    let file = File::open(workload)?;
    let mut operations = Vec::new();
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        operations.push(
            serde_json::from_str::<Operation>(&line)
                .map_err(|error| format!("line {}: {error}", index + 1))?,
        );
    }
    for entry in replay(&operations)? {
        println!("{}", serde_json::to_string(&entry)?);
    }
    Ok(())
}
