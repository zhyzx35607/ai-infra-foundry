use git_object_reachability::{inspect, Limits};
use std::{env, path::PathBuf, process};
fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut objects = None;
    let mut roots = Vec::new();
    let mut indexes = Vec::new();
    let mut limits = Limits::default();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--objects" => {
                objects = Some(PathBuf::from(
                    args.next().ok_or("--objects requires a path")?,
                ))
            }
            "--root" => roots.push(args.next().ok_or("--root requires an object id")?),
            "--index" => indexes.push(PathBuf::from(args.next().ok_or("--index requires a path")?)),
            "--max-objects" => {
                limits.max_objects = args
                    .next()
                    .ok_or("--max-objects requires a value")?
                    .parse()
                    .map_err(|_| "invalid --max-objects")?
            }
            "--max-bytes" => {
                limits.max_total_bytes = args
                    .next()
                    .ok_or("--max-bytes requires a value")?
                    .parse()
                    .map_err(|_| "invalid --max-bytes")?
            }
            "--max-object-bytes" => {
                limits.max_object_bytes = args
                    .next()
                    .ok_or("--max-object-bytes requires a value")?
                    .parse()
                    .map_err(|_| "invalid --max-object-bytes")?
            }
            "--help" | "-h" => {
                println!("usage: git-object-reachability --objects DIR --root SHA1 [--root SHA1] [--index FILE] [--max-objects N] [--max-bytes N] [--max-object-bytes N]");
                return Ok(());
            }
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    let objects = objects.ok_or("--objects is required")?;
    if roots.is_empty() {
        return Err("at least one --root is required".into());
    }
    let report = inspect(&objects, &roots, &indexes, limits).map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2)
    }
}
