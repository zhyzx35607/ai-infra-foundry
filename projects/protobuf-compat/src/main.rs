use protobuf_compat::{compare, load_descriptor_set, Policy};
use std::{env, fs, process::ExitCode};
fn run() -> Result<bool, String> {
    let mut a = env::args().skip(1);
    let old=a.next().ok_or("usage: protobuf-compat BASELINE.pb CANDIDATE.pb [--policy wire|source|strict] [--format text|json]")?;
    let new = a.next().ok_or("candidate descriptor set is required")?;
    let (mut policy, mut format) = (Policy::Wire, "text".to_string());
    while let Some(x) = a.next() {
        match x.as_str() {
            "--policy" => {
                policy = a
                    .next()
                    .ok_or("--policy requires wire, source, or strict")?
                    .parse()?
            }
            "--format" => format = a.next().ok_or("--format requires text or json")?,
            _ => return Err(format!("unknown option {x}")),
        }
    }
    if format != "text" && format != "json" {
        return Err("--format requires text or json".into());
    }
    let old = load_descriptor_set(&fs::read(&old).map_err(|e| e.to_string())?)?;
    let new = load_descriptor_set(&fs::read(&new).map_err(|e| e.to_string())?)?;
    let r = compare(&old, &new, policy);
    if format == "json" {
        println!(
            "{}",
            serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?
        )
    } else {
        println!(
            "{}",
            if r.compatible {
                "COMPATIBLE"
            } else {
                "INCOMPATIBLE"
            }
        );
        for d in r.diagnostics {
            println!("{:?} {} {} — {}", d.severity, d.code, d.path, d.message)
        }
    }
    Ok(r.compatible)
}
fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("protobuf-compat: {e}");
            ExitCode::from(2)
        }
    }
}
