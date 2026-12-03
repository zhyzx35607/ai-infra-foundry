use model_adapter_compat_auditor::{audit, Manifest};
use std::{
    env, fs,
    io::{self, Read},
};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let input = match args.as_slice() {
        [] => {
            let mut input = String::new();
            io::stdin().read_to_string(&mut input)?;
            input
        }
        [flag] if flag == "-" => {
            let mut input = String::new();
            io::stdin().read_to_string(&mut input)?;
            input
        }
        [path] => fs::read_to_string(path)?,
        _ => return Err("usage: model-adapter-compat-auditor [manifest.json|-]".into()),
    };
    let manifest: Manifest = serde_json::from_str(&input)?;
    let report = audit(&manifest)?;
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
