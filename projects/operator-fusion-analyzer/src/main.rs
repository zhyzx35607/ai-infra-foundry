use operator_fusion_analyzer::Request;
use std::{
    env, fs,
    io::{self, Read},
};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut input = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => input = Some(args.next().ok_or("--input requires a path")?),
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    let source = if let Some(path) = input {
        fs::read_to_string(path).map_err(|e| e.to_string())?
    } else {
        let mut s = String::new();
        io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| e.to_string())?;
        s
    };
    let request: Request = serde_json::from_str(&source).map_err(|e| e.to_string())?;
    let report = request.analyze()?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(2);
    }
}
