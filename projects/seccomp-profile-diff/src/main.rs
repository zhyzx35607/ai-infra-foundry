use seccomp_profile_diff::{diff, parse_bounded_json, parse_profile, MAX_JSON_BYTES};
use std::{
    fs,
    io::{self, Read},
    process,
};

struct Args {
    before: String,
    after: String,
}
impl Args {
    fn parse() -> Result<Self, String> {
        let mut args = std::env::args().skip(1);
        match (args.next(), args.next(), args.next()) {
            (Some(before), Some(after), None) => Ok(Self { before, after }),
            _ => Err("usage: seccomp-profile-diff <before.json|-> <after.json|->".into()),
        }
    }
}
fn read(path: &str) -> Result<Vec<u8>, String> {
    let bytes = if path == "-" {
        let mut b = Vec::new();
        io::stdin()
            .take((MAX_JSON_BYTES + 1) as u64)
            .read_to_end(&mut b)
            .map_err(|e| e.to_string())?;
        b
    } else {
        fs::read(path).map_err(|e| format!("{path}: {e}"))?
    };
    if bytes.len() > MAX_JSON_BYTES {
        return Err(format!("input exceeds {MAX_JSON_BYTES} byte limit"));
    }
    Ok(bytes)
}
fn profile(path: &str) -> Result<seccomp_profile_diff::Profile, String> {
    let value = parse_bounded_json(&read(path)?)?;
    parse_profile(&value)
        .map_err(|e| serde_json::to_string(&e).unwrap_or_else(|_| "invalid seccomp profile".into()))
}
fn run() -> Result<(), String> {
    let a = Args::parse()?;
    let result = diff(&profile(&a.before)?, &profile(&a.after)?);
    println!(
        "{}",
        serde_json::to_string_pretty(&result).expect("serialize diff")
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(1);
    }
}
