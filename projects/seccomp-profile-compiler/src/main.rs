use seccomp_profile_compiler::{compile, parse_policy, report};
use std::{
    env, fs,
    io::{self, Read},
};

fn run() -> Result<(), String> {
    let arg = env::args().nth(1);
    let mut source = String::new();
    if let Some(path) = arg {
        source = fs::read_to_string(path).map_err(|e| e.to_string())?;
    } else {
        io::stdin()
            .read_to_string(&mut source)
            .map_err(|e| e.to_string())?;
    }
    let policy = parse_policy(&source).map_err(|e| e.to_string())?;
    let compiled = compile(policy).map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report(&compiled)).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(2);
    }
}
