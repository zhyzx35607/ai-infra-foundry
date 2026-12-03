use key_rotation_planner::{plan, Input};
use std::{
    env, fs,
    io::{self, Read},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input_path = None;
    let mut output_path = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => input_path = Some(args.next().ok_or("--input requires a path")?),
            "--output" => output_path = Some(args.next().ok_or("--output requires a path")?),
            "-h" | "--help" => {
                println!("key-rotation-planner --input FILE [--output FILE]\nReads version 1 JSON and emits a deterministic JSON plan/report.");
                return Ok(());
            }
            _ => return Err(format!("unknown argument: {arg}").into()),
        }
    }
    let mut source = String::new();
    if let Some(path) = input_path {
        source = fs::read_to_string(path)?;
    } else {
        io::stdin().read_to_string(&mut source)?;
    }
    let input: Input = serde_json::from_str(&source)?;
    let report = serde_json::to_string_pretty(&plan(&input))?;
    if let Some(path) = output_path {
        fs::write(path, report)?;
    } else {
        println!("{report}");
    }
    Ok(())
}
