use build_context_analyzer::{analyze, read_ignore_file};
use std::{env, path::PathBuf, process};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let context = PathBuf::from(args.next().ok_or(
        "usage: build-context-analyzer CONTEXT [--stage NAME] [--format json|text] [--max-bytes N]",
    )?);
    let (mut stage, mut format, mut max_bytes) =
        ("default".to_owned(), "text".to_owned(), 10 * 1024 * 1024u64);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--stage" => stage = args.next().ok_or("missing stage name")?,
            "--format" => format = args.next().ok_or("missing format")?,
            "--max-bytes" => max_bytes = args.next().ok_or("missing byte threshold")?.parse()?,
            _ => return Err(format!("unknown option {arg}").into()),
        }
    }
    if format != "json" && format != "text" {
        return Err("format must be json or text".into());
    }
    let rules = read_ignore_file(&context)?;
    let report = analyze(
        &context,
        &stage,
        &rules,
        &[
            ".env".into(),
            "id_rsa".into(),
            "secret".into(),
            "credential".into(),
            "token".into(),
        ],
        max_bytes,
    )?;
    if format == "json" {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("Context {} (stage {})", report.context, report.stage);
        for entry in &report.entries {
            println!(
                "{}\t{}\t{}",
                if entry.included {
                    "included"
                } else {
                    "excluded"
                },
                entry.path,
                entry
                    .rule
                    .map_or("no matching rule".into(), |n| format!("rule line {n}"))
            );
        }
        for finding in &report.findings {
            println!(
                "FINDING {} {}: {}",
                finding.kind,
                finding.path.as_deref().unwrap_or("."),
                finding.evidence
            );
        }
    }
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
