use git_change_impact_analyzer::{analyze, history};
use std::path::Path;

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let repo = args.next().ok_or("usage: git-change-impact-analyzer REPOSITORY --files PATH[,PATH...] [--limit N] [--include-merges] [--format json|text]")?;
    let mut changed = Vec::new();
    let mut limit = 200usize;
    let mut format = "json".to_owned();
    let mut include_merges = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--files" => {
                changed = args
                    .next()
                    .ok_or("--files requires comma-separated paths")?
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            }
            "--limit" => limit = args.next().ok_or("--limit requires a number")?.parse()?,
            "--format" => format = args.next().ok_or("--format requires json or text")?,
            "--include-merges" => include_merges = true,
            _ => return Err(format!("unknown option: {arg}").into()),
        }
    }
    if changed.is_empty() {
        return Err("at least one changed path is required".into());
    }
    let repository = Path::new(&repo);
    let history = history::load_history(
        repository,
        &history::HistoryOptions {
            max_commits: limit,
            include_merges,
        },
    )?;
    let report = analyze(repository, &history, &changed);
    match format.as_str() {
        "json" => println!("{}", serde_json::to_string_pretty(&report)?),
        "text" => {
            println!(
                "Analyzed {} commits (history truncated: {})",
                report.commits_analyzed, report.history_truncated
            );
            for item in &report.rankings {
                println!(
                    "{:.4}\t{}\t(direct {:.2}, co-change {:.2}, churn {:.2}, ownership {:.2})",
                    item.score, item.path, item.direct, item.cochange, item.churn, item.ownership
                );
            }
        }
        _ => return Err("format must be json or text".into()),
    }
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("git-change-impact-analyzer: {error}");
        std::process::exit(2);
    }
}
