use rust_monomorphization_auditor::{analyze, render_text};
use std::{env, path::Path};
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let path = args.next().ok_or_else(|| {
        "usage: rust-monomorphization-auditor <source-dir> [--format text|json]".to_string()
    })?;
    let mut format = "text";
    while let Some(a) = args.next() {
        if a == "--format" {
            format = args.next().ok_or("--format requires text or json")?.leak();
        } else {
            return Err(format!("unknown argument: {a}"));
        }
    }
    if format != "text" && format != "json" {
        return Err("format must be text or json".into());
    }
    let report = analyze(Path::new(&path))?;
    if format == "json" {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        print!("{}", render_text(&report));
    }
    Ok(())
}
