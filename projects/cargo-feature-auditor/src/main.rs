use cargo_feature_auditor::{analyze, compare, workspace_manifest};
use std::{env, path::PathBuf, process};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut manifest = None;
    let mut target = "x86_64-unknown-linux-gnu".to_owned();
    let mut features = Vec::new();
    let mut compare_features = None;
    let mut member = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--manifest-path" => {
                manifest = Some(PathBuf::from(
                    args.next().ok_or("--manifest-path requires a value")?,
                ))
            }
            "--target" => target = args.next().ok_or("--target requires a value")?,
            "--member" => member = Some(args.next().ok_or("--member requires a value")?),
            "--features" => {
                features = args
                    .next()
                    .ok_or("--features requires a value")?
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            }
            "--compare-features" => {
                compare_features = Some(
                    args.next()
                        .ok_or("--compare-features requires a value")?
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect::<Vec<_>>(),
                )
            }
            "--help" | "-h" => {
                println!("cargo-feature-auditor --manifest-path Cargo.toml [--member path] [--target triple] [--features list] [--compare-features list]");
                return Ok(());
            }
            value => return Err(format!("unknown argument {value}")),
        }
    }
    let mut manifest = manifest.ok_or("--manifest-path is required")?;
    if manifest.file_name().is_some_and(|n| n == "Cargo.toml") {
        let text = std::fs::read_to_string(&manifest).map_err(|e| e.to_string())?;
        if text.contains("[workspace]") && !text.contains("[package]") {
            manifest = workspace_manifest(&manifest, member.as_deref())?;
        }
    }
    let report = analyze(&manifest, &target, &features)?;
    if let Some(other) = compare_features {
        let after = analyze(&manifest, &target, &other)?;
        let added = compare(&report, &after);
        println!(
            "{}",
            serde_json::json!({"before":report,"after":after,"added_features":added})
        );
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2)
    }
}
