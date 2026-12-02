use serde::Serialize;
use std::{
    fmt, fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize)]
pub struct Rule {
    pub line: usize,
    pub pattern: String,
    pub negated: bool,
}
#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub path: String,
    pub included: bool,
    pub rule: Option<usize>,
    pub stage: String,
    pub bytes: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub kind: String,
    pub path: Option<String>,
    pub evidence: String,
    pub stage: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub stage: String,
    pub context: String,
    pub entries: Vec<Entry>,
    pub findings: Vec<Finding>,
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    InvalidRule(usize, String),
    InvalidPath,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::InvalidRule(n, s) => write!(f, "invalid ignore rule at line {n}: {s}"),
            Self::InvalidPath => write!(f, "path is not valid UTF-8"),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

pub fn parse_rules(text: &str) -> Result<Vec<Rule>, Error> {
    let mut rules = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (negated, value) = if let Some(rest) = line.strip_prefix('!') {
            (true, rest)
        } else {
            (false, line)
        };
        let value = value.trim_matches('/');
        if value.is_empty()
            || value.contains('\0')
            || value.split('/').any(|part| part == "..")
            || value.chars().any(|c| c == '[' || c == ']')
        {
            return Err(Error::InvalidRule(index + 1, raw.to_owned()));
        }
        rules.push(Rule {
            line: index + 1,
            pattern: value.to_owned(),
            negated,
        });
    }
    Ok(rules)
}

fn component_match(pattern: &[u8], value: &[u8]) -> bool {
    let (mut p, mut v, mut star, mut retry) = (0, 0, None, 0);
    while v < value.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == value[v]) {
            p += 1;
            v += 1;
        } else if p < pattern.len() && pattern[p] == b'*' {
            star = Some(p);
            p += 1;
            retry = v;
        } else if let Some(s) = star {
            retry += 1;
            v = retry;
            p = s + 1;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

fn glob_parts(pattern: &[&str], path: &[&str]) -> bool {
    if pattern.is_empty() {
        return path.is_empty();
    }
    if pattern[0] == "**" {
        return glob_parts(&pattern[1..], path)
            || (!path.is_empty() && glob_parts(pattern, &path[1..]));
    }
    !path.is_empty()
        && component_match(pattern[0].as_bytes(), path[0].as_bytes())
        && glob_parts(&pattern[1..], &path[1..])
}

fn matches(rule: &Rule, path: &str) -> bool {
    let p: Vec<_> = rule.pattern.split('/').collect();
    let parts: Vec<_> = path.split('/').collect();
    if !rule.pattern.contains('/') {
        return parts
            .iter()
            .any(|part| component_match(rule.pattern.as_bytes(), part.as_bytes()));
    }
    (0..parts.len()).any(|start| {
        let suffix = &parts[start..];
        (0..=suffix.len()).any(|end| glob_parts(&p, &suffix[..end]))
    })
}

fn walk(
    root: &Path,
    current: &Path,
    rules: &[Rule],
    stage: &str,
    entries: &mut Vec<Entry>,
) -> Result<(), Error> {
    let mut children = fs::read_dir(current)?.collect::<Result<Vec<_>, _>>()?;
    children.sort_by_key(|e| e.file_name());
    for child in children {
        let path = child.path();
        let relative = path.strip_prefix(root).map_err(|_| Error::InvalidPath)?;
        let name = relative
            .to_str()
            .ok_or(Error::InvalidPath)?
            .replace('\\', "/");
        let metadata = fs::symlink_metadata(&path)?;
        let directory = metadata.is_dir();
        let mut included = true;
        let mut last_rule = None;
        for rule in rules {
            if matches(rule, &name) {
                included = rule.negated;
                last_rule = Some(rule.line);
            }
        }
        let bytes = if metadata.is_file() {
            metadata.len()
        } else {
            0
        };
        entries.push(Entry {
            path: name,
            included,
            rule: last_rule,
            stage: stage.to_owned(),
            bytes,
        });
        if directory {
            walk(root, &path, rules, stage, entries)?;
        }
    }
    Ok(())
}

pub fn analyze(
    context: &Path,
    stage: &str,
    rules_text: &str,
    secret_names: &[String],
    max_bytes: u64,
) -> Result<Report, Error> {
    let rules = parse_rules(rules_text)?;
    let root = fs::canonicalize(context)?;
    let mut entries = Vec::new();
    walk(&root, &root, &rules, stage, &mut entries)?;
    let included_files: Vec<_> = entries
        .iter()
        .filter(|e| e.included && e.bytes > 0)
        .collect();
    let mut findings = Vec::new();
    for e in &included_files {
        let base = e
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&e.path)
            .to_ascii_lowercase();
        if secret_names
            .iter()
            .any(|s| base.contains(&s.to_ascii_lowercase()))
        {
            findings.push(Finding {
                kind: "secret-like-path".into(),
                path: Some(e.path.clone()),
                evidence: format!(
                    "included filename matches configured secret marker; {} bytes",
                    e.bytes
                ),
                stage: stage.into(),
            });
        }
        if e.bytes > max_bytes {
            findings.push(Finding {
                kind: "oversized-file".into(),
                path: Some(e.path.clone()),
                evidence: format!(
                    "included file is {} bytes, above threshold {}",
                    e.bytes, max_bytes
                ),
                stage: stage.into(),
            });
        }
    }
    let total = entries.iter().filter(|e| e.bytes > 0).count();
    if total > 0 && included_files.len() * 4 >= total * 3 {
        findings.push(Finding {
            kind: "broad-context-inclusion".into(),
            path: None,
            evidence: format!("{} of {} files are included", included_files.len(), total),
            stage: stage.into(),
        });
    }
    Ok(Report {
        stage: stage.into(),
        context: root.to_string_lossy().into_owned(),
        entries,
        findings,
    })
}

pub fn read_ignore_file(context: &Path) -> Result<String, Error> {
    let path: PathBuf = context.join(".dockerignore");
    match fs::read_to_string(path) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(Error::Io(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn glob_negation_and_nested_directory_semantics() {
        let rules = parse_rules("*.log\nsecrets/**\n!secrets/public.txt").unwrap();
        assert!(matches(&rules[0], "a/b.log"));
        assert!(matches(&rules[1], "secrets/nested/key"));
        assert!(rules[2].negated && matches(&rules[2], "secrets/public.txt"));
    }
    #[test]
    fn malformed_rules_fail_with_line_number() {
        assert!(matches!(
            parse_rules("ok\n../bad"),
            Err(Error::InvalidRule(2, _))
        ));
    }
}
