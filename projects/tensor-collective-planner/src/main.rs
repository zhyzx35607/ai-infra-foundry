use std::{
    env, fs,
    io::{self, Read},
    process::ExitCode,
};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let input = if let Some(path) = args.next() {
        fs::read(path)?
    } else {
        let mut bytes = Vec::new();
        io::stdin().read_to_end(&mut bytes)?;
        bytes
    };
    if input.len() > 4 * 1024 * 1024 {
        return Err("input exceeds the 4 MiB limit".into());
    }
    if args.next().is_some() {
        return Err("usage: tensor-collective-planner [input.json]".into());
    }
    let parsed: tensor_collective_planner::schema::Input = serde_json::from_slice(&input)?;
    if parsed.version != 1
        || parsed.topology.devices.len() > 256
        || parsed.topology.links.len() > 4096
        || parsed.operations.len() > 1024
        || parsed
            .operations
            .iter()
            .any(|op| op.participants.len() > 256 || op.tensor_bytes > (1_u64 << 40))
    {
        return Err("input exceeds supported version or planner bounds".into());
    }
    let report = tensor_collective_planner::plan(&parsed);
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
