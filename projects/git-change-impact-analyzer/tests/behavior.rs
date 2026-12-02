use git_change_impact_analyzer::{analyze, history::HistoryOptions};
use std::{path::Path, process::Command};

#[test]
fn bounded_rename_aware_history_produces_stable_rankings() {
    let base = std::env::temp_dir().join(format!("git-impact-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    Command::new("sh")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/fixtures/create-synthetic-repo.sh"
        ))
        .arg(&base)
        .status()
        .unwrap();
    let history = git_change_impact_analyzer::load(
        &base,
        &HistoryOptions {
            max_commits: 2,
            include_merges: false,
        },
    )
    .unwrap();
    assert_eq!(history.commits.len(), 2);
    assert!(history.truncated);
    assert!(history
        .commits
        .iter()
        .flat_map(|c| &c.changes)
        .any(|c| c.status == 'R' && c.previous_path.as_deref() == Some("docs/guide.md")));
    let changed = vec!["src/core.rs".to_owned()];
    let first = analyze(Path::new(&base), &history, &changed);
    let second = analyze(Path::new(&base), &history, &changed);
    assert_eq!(
        first.rankings.iter().map(|r| &r.path).collect::<Vec<_>>(),
        second.rankings.iter().map(|r| &r.path).collect::<Vec<_>>()
    );
    assert_eq!(first.rankings[0].path, "src/core.rs");
    let _ = std::fs::remove_dir_all(base);
}
