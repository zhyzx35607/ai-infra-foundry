pub mod history;
pub mod metrics;

use history::{History, HistoryOptions};
use metrics::{FileChurn, FileMetrics};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize)]
pub struct Impact {
    pub path: String,
    pub score: f64,
    pub direct: f64,
    pub cochange: f64,
    pub churn: f64,
    pub ownership: f64,
    pub metrics: FileMetrics,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub version: u32,
    pub repository: String,
    pub commits_analyzed: usize,
    pub history_truncated: bool,
    pub changed_files: Vec<String>,
    pub rankings: Vec<Impact>,
}

/// Analyze a supplied changed-file set against a previously bounded history.
pub fn analyze(repo: &Path, history: &History, changed: &[String]) -> Report {
    let seeds: BTreeSet<&str> = changed.iter().map(String::as_str).collect();
    let mut weights: BTreeMap<String, f64> = BTreeMap::new();
    let mut totals: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    for commit in &history.commits {
        let mut paths = BTreeSet::new();
        for change in &commit.changes {
            paths.insert(change.path.as_str());
            if let Some(old) = change.previous_path.as_deref() {
                paths.insert(old);
            }
            let entry = totals.entry(change.path.clone()).or_default();
            entry.0 = entry.0.saturating_add(change.additions);
            entry.1 = entry.1.saturating_add(change.deletions);
        }
        let n = paths.len().max(1) as f64;
        for path in &paths {
            if !seeds.contains(path) {
                let matches = paths.iter().filter(|p| seeds.contains(**p)).count() as f64;
                *weights.entry((*path).to_owned()).or_default() += matches / (n - 1.0).max(1.0);
            }
        }
    }
    let mut candidates: BTreeSet<String> = weights.keys().cloned().collect();
    candidates.extend(changed.iter().cloned());
    let mut scored: Vec<Impact> = candidates
        .into_iter()
        .map(|path| {
            let (additions, deletions) = totals.get(&path).copied().unwrap_or_default();
            let owners = blame(repo, &path).unwrap_or_default();
            let metrics = metrics::measure(&FileChurn {
                path: path.clone(),
                additions,
                deletions,
                owners,
            });
            let direct = f64::from(seeds.contains(path.as_str()));
            let cochange =
                weights.get(&path).copied().unwrap_or(0.0) / history.commits.len().max(1) as f64;
            let churn = metrics.churn_score;
            let ownership = metrics.ownership_concentration;
            let score = 0.45 * direct
                + 0.35 * cochange
                + 0.15 * normalize(churn, &totals)
                + 0.05 * ownership;
            Impact {
                path,
                score,
                direct,
                cochange,
                churn,
                ownership,
                metrics,
            }
        })
        .collect();
    scored.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
    });
    Report {
        version: 1,
        repository: repo.to_string_lossy().into_owned(),
        commits_analyzed: history.commits.len(),
        history_truncated: history.truncated,
        changed_files: changed.to_vec(),
        rankings: scored,
    }
}

fn normalize(churn: f64, totals: &BTreeMap<String, (u64, u64)>) -> f64 {
    let max = totals
        .values()
        .map(|(a, d)| (a.saturating_add(*d) as f64).ln_1p())
        .fold(0.0, f64::max);
    if max == 0.0 {
        0.0
    } else {
        churn / max
    }
}

fn blame(repo: &Path, path: &str) -> Result<BTreeMap<String, u64>, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["blame", "--line-porcelain", "HEAD", "--", path])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Ok(BTreeMap::new());
    }
    let mut owners = BTreeMap::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some(author) = line.strip_prefix("author ") {
            *owners.entry(author.to_owned()).or_insert(0) += 1;
        }
    }
    Ok(owners)
}

pub fn load(repo: &Path, options: &HistoryOptions) -> Result<History, history::Error> {
    history::load_history(repo, options)
}
