use grpc_proto_codegen_planner::{analyze, decode};
use std::{
    env, fs,
    io::{self, Read},
    process,
};

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut input = None;
    let mut changed = Vec::new();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => input = Some(args.next().ok_or("--input requires a path")?),
            "--changed" => changed.push(args.next().ok_or("--changed requires a file name")?),
            "--help" | "-h" => {
                println!("Usage: grpc-proto-codegen-planner [--input FILE] [--changed FILE ...]\\nReads a binary FileDescriptorSet from FILE or stdin and emits stable JSON.");
                return Ok(());
            }
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    let bytes = if let Some(path) = input {
        let file = fs::File::open(path).map_err(|e| format!("unable to read input: {e}"))?;
        let mut bytes = Vec::new();
        file.take((32 * 1024 * 1024 + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("unable to read input: {e}"))?;
        bytes
    } else {
        let mut bytes = Vec::new();
        io::stdin()
            .take((32 * 1024 * 1024 + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("unable to read stdin: {e}"))?;
        bytes
    };
    let set = decode(&bytes)?;
    let plan = analyze(&set, &changed)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&plan).map_err(|e| e.to_string())?
    );
    Ok(())
}
