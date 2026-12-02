//! Bounded, local Git history ingestion.
//!
//! Git is invoked with argument vectors (never through a shell), and all
//! traversal is limited by `HistoryOptions::max_commits`.

use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone)]
pub struct HistoryOptions {
    pub max_commits: usize,
    /// Include merge commits. Their file list is the diff from the first parent.
    pub include_merges: bool,
}

impl Default for HistoryOptions {
    fn default() -> Self {
        Self {
            max_commits: 500,
            include_merges: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    /// Git's name-status letter (A, M, D, R, C, T, U, or X).
    pub status: char,
    /// Destination path for a rename/copy; otherwise the affected path.
    pub path: String,
    /// Source path for a rename/copy.
    pub previous_path: Option<String>,
    /// Text lines inserted and deleted in this commit (binary files count as 0).
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Debug, Clone)]
pub struct Commit {
    pub id: String,
    pub parents: Vec<String>,
    pub changes: Vec<FileChange>,
}

#[derive(Debug, Clone)]
pub struct History {
    pub commits: Vec<Commit>,
    /// True when the limit cut off additional reachable commits.
    pub truncated: bool,
}

#[derive(Debug)]
pub struct Error(String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}

fn git(repo: &Path, args: &[&str]) -> Result<Vec<u8>, Error> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| Error(format!("could not run git: {e}")))?;
    if !output.status.success() {
        return Err(Error(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output.stdout)
}

/// Read reachable commits newest-first and detect renames using Git's similarity
/// detection. A merge commit's changed paths are measured against its first parent.
pub fn load_history(repo: impl AsRef<Path>, options: &HistoryOptions) -> Result<History, Error> {
    let repo = repo.as_ref();
    let requested = options.max_commits.max(1);
    let count_arg = requested.saturating_add(1).to_string();
    let mut rev_args = vec![
        "rev-list",
        "--topo-order",
        "--parents",
        "--max-count",
        &count_arg,
    ];
    if !options.include_merges {
        rev_args.push("--no-merges");
    }
    rev_args.push("HEAD");
    let listing = git(repo, &rev_args)?;
    let rows: Vec<&[u8]> = listing
        .split(|b| *b == b'\n')
        .filter(|row| !row.is_empty())
        .collect();
    let truncated = rows.len() > requested;
    let mut commits = Vec::with_capacity(rows.len().min(requested));
    for row in rows.iter().take(requested) {
        let fields: Vec<String> = String::from_utf8_lossy(row)
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let Some(id) = fields.first().cloned() else {
            continue;
        };
        let parents = fields.iter().skip(1).cloned().collect::<Vec<_>>();
        if parents.len() > 1 && !options.include_merges {
            continue;
        }
        // For merges use first-parent semantics to avoid counting a merge's
        // resolution against every parent multiple times. `git diff-tree`
        // without an explicit parent emits no paths for a merge by default.
        let raw = if let Some(parent) = parents.first() {
            git(repo, &["diff", "--name-status", "-M", "-z", parent, &id])?
        } else {
            git(
                repo,
                &[
                    "diff-tree",
                    "--root",
                    "--no-commit-id",
                    "--name-status",
                    "-r",
                    "-M",
                    "-z",
                    &id,
                ],
            )?
        };
        let mut changes = parse_name_status(&raw)?;
        let numstat = if let Some(parent) = parents.first() {
            git(repo, &["diff", "--numstat", "-M", "-z", parent, &id])?
        } else {
            git(
                repo,
                &[
                    "diff-tree",
                    "--root",
                    "--no-commit-id",
                    "--numstat",
                    "-r",
                    "-M",
                    "-z",
                    &id,
                ],
            )?
        };
        apply_numstat(&mut changes, &numstat)?;
        commits.push(Commit {
            id,
            parents,
            changes,
        });
    }
    Ok(History { commits, truncated })
}

fn parse_name_status(raw: &[u8]) -> Result<Vec<FileChange>, Error> {
    let fields: Vec<&[u8]> = raw
        .split(|b| *b == 0)
        .filter(|part| !part.is_empty())
        .collect();
    let mut result = Vec::new();
    let mut cursor = 0;
    while cursor < fields.len() {
        let status_field = fields[cursor];
        cursor += 1;
        let status_text = std::str::from_utf8(status_field)
            .map_err(|_| Error("invalid Git status encoding".into()))?;
        let status = status_text
            .chars()
            .next()
            .ok_or_else(|| Error("empty Git status".into()))?;
        if status == 'R' || status == 'C' {
            if cursor + 1 >= fields.len() {
                return Err(Error("truncated rename/copy record from Git".into()));
            }
            let old = String::from_utf8_lossy(fields[cursor]).into_owned();
            let new = String::from_utf8_lossy(fields[cursor + 1]).into_owned();
            cursor += 2;
            result.push(FileChange {
                status,
                path: new,
                previous_path: Some(old),
                additions: 0,
                deletions: 0,
            });
        } else {
            let Some(path) = fields.get(cursor) else {
                return Err(Error("truncated path record from Git".into()));
            };
            cursor += 1;
            result.push(FileChange {
                status,
                path: String::from_utf8_lossy(path).into_owned(),
                previous_path: None,
                additions: 0,
                deletions: 0,
            });
        }
    }
    Ok(result)
}

fn apply_numstat(changes: &mut [FileChange], raw: &[u8]) -> Result<(), Error> {
    let fields: Vec<&[u8]> = raw
        .split(|b| *b == 0)
        .filter(|part| !part.is_empty())
        .collect();
    let mut cursor = 0;
    while cursor < fields.len() {
        let columns: Vec<&[u8]> = fields[cursor].splitn(3, |b| *b == b'\t').collect();
        cursor += 1;
        if columns.len() != 3 {
            return Err(Error("invalid git numstat record".into()));
        }
        let number = |value: &[u8]| -> Result<u64, Error> {
            if value == b"-" {
                Ok(0)
            } else {
                std::str::from_utf8(value)
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| Error("invalid line count from git numstat".into()))
            }
        };
        let additions = number(columns[0])?;
        let deletions = number(columns[1])?;
        let path = if columns[2].is_empty() {
            if cursor + 1 >= fields.len() {
                return Err(Error("truncated rename numstat record".into()));
            }
            cursor += 2;
            String::from_utf8_lossy(fields[cursor - 1]).into_owned()
        } else {
            String::from_utf8_lossy(columns[2]).into_owned()
        };
        if let Some(change) = changes.iter_mut().find(|change| change.path == path) {
            change.additions = additions;
            change.deletions = deletions;
        }
    }
    Ok(())
}
