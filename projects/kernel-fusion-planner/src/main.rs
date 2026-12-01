use kernel_fusion_planner::{compare_policies, Request};
use std::{
    env, fs,
    io::{self, Read},
};
fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut input = None;
    let mut compare = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => input = Some(args.next().ok_or("--input requires a path")?),
            "--compare-policies" => compare = true,
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    let source = if let Some(path) = input {
        fs::read_to_string(path).map_err(|e| e.to_string())?
    } else {
        let mut text = String::new();
        io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        text
    };
    let request: Request = serde_json::from_str(&source).map_err(|e| e.to_string())?;
    let result = if compare {
        serde_json::to_value(compare_policies(&request)?).map_err(|e| e.to_string())?
    } else {
        serde_json::to_value(request.plan()?).map_err(|e| e.to_string())?
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(2);
    }
}
