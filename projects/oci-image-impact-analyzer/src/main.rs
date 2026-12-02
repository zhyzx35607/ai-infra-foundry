use oci_image_impact_analyzer::{analyze, parse_input};
use std::{env, fs};
fn main() {
    if let Err(e) = run() {
        eprintln!("oci-image-impact-analyzer: {e}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 4 || (args[1] != "--json" && args[1] != "--text") {
        return Err(
            "usage: oci-image-impact-analyzer (--json|--text) BEFORE.json AFTER.json".into(),
        );
    }
    let before = parse_input(&fs::read(&args[2])?)?;
    let after = parse_input(&fs::read(&args[3])?)?;
    let report = analyze(&before, &after);
    if args[1] == "--json" {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "before {}\nafter  {}",
            report.before_digest, report.after_digest
        );
        for f in report.findings {
            let platform = f
                .platform
                .map(|p| {
                    format!(
                        "{}:{}{}",
                        p.os,
                        p.architecture,
                        p.variant.map(|v| format!("/{v}")).unwrap_or_default()
                    )
                })
                .unwrap_or_else(|| "index".into());
            println!("{} [{}] {}", f.code, platform, f.detail);
        }
    }
    Ok(())
}
