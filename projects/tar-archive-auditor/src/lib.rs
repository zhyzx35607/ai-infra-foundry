//! A read-only, bounded TAR structure and extraction-safety auditor.
//!
//! Inspection consumes a [`Read`] stream and never opens archive members or
//! writes to the filesystem. A plan is emitted only when every parsed entry is
//! supported and the complete archive passes validation.

mod parser;

use parser::parse;
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{self, Read};

/// Resource limits used while parsing and validating an archive.
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_entries: u64,
    pub max_expanded_bytes: u64,
    pub max_metadata_bytes: u64,
    pub max_path_bytes: usize,
    pub max_path_depth: usize,
    pub max_archive_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: 100_000,
            max_expanded_bytes: 1 << 40,
            max_metadata_bytes: 1 << 20,
            max_path_bytes: 4096,
            max_path_depth: 128,
            max_archive_bytes: 1 << 34,
        }
    }
}

/// The result of auditing one TAR stream.
#[derive(Debug, Serialize)]
pub struct Report {
    /// True only if the archive is complete, supported, and has no findings.
    pub valid: bool,
    /// True when the end markers and all archive records were read.
    pub complete: bool,
    /// Number of bytes consumed from the input stream.
    pub archive_bytes: u64,
    /// Parsed entries, including entries which failed safety checks.
    pub entries: Vec<Entry>,
    /// A deterministic plan, present only when the entire archive is valid.
    pub extraction_plan: Vec<Entry>,
    pub findings: Vec<Finding>,
}

/// One archive entry as interpreted by the auditor.
#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub index: u64,
    /// Normalized destination when safe, otherwise the archive-provided path.
    pub path: String,
    pub kind: String,
    pub size: u64,
    pub link_target: Option<String>,
}

/// A deterministic diagnostic tied to a path and entry where possible.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub code: String,
    pub path: Option<String>,
    pub entry_index: Option<u64>,
    pub message: String,
}

/// Inspect a TAR stream without extracting or mutating any files.
pub fn inspect<R: Read>(reader: R, limits: &Limits) -> io::Result<Report> {
    let parsed = parse(reader, limits)?;
    let mut findings = parsed.findings;
    let mut entries = Vec::with_capacity(parsed.entries.len());
    let mut destinations = BTreeMap::<String, String>::new();
    let mut safe_paths = BTreeMap::<String, String>::new();
    let mut candidate_plan = Vec::with_capacity(parsed.entries.len());

    for parsed_entry in parsed.entries {
        let index = parsed_entry.index;
        let raw_path = parsed_entry.path;
        let path_result = normalize_path(&raw_path);
        let (path, path_safe) = match path_result {
            Ok(path) => (path, true),
            Err(message) => {
                push_finding(
                    &mut findings,
                    "unsafe_path",
                    Some(&raw_path),
                    Some(index),
                    message,
                );
                (raw_path.clone(), false)
            }
        };
        let kind = parsed_entry.kind;
        let mut entry_safe = path_safe && parsed_entry.path_is_utf8;

        if !parsed_entry.path_is_utf8 {
            push_finding(
                &mut findings,
                "invalid_path_encoding",
                Some(&raw_path),
                Some(index),
                "destination path is not valid UTF-8",
            );
            entry_safe = false;
        }
        if path_safe
            && (raw_path.len() > limits.max_path_bytes
                || path.split('/').count() > limits.max_path_depth)
        {
            push_finding(
                &mut findings,
                "path_limit",
                Some(&raw_path),
                Some(index),
                "path byte length or component depth exceeds its configured limit",
            );
            entry_safe = false;
        }
        if kind == "unsupported" {
            push_finding(
                &mut findings,
                "unsupported_type",
                Some(&raw_path),
                Some(index),
                "TAR entry type cannot be represented safely in an extraction plan",
            );
            entry_safe = false;
        }

        let mut planned_link = parsed_entry.link_target.clone();
        if matches!(kind.as_str(), "symlink" | "hardlink") {
            match parsed_entry.link_target.as_deref() {
                Some(target) if parsed_entry.link_is_utf8 => {
                    match normalize_link_target(&path, target, kind == "hardlink") {
                        Ok((resolved, canonical_target)) => {
                            if target.len() > limits.max_path_bytes
                                || target.split('/').count() > limits.max_path_depth
                                || resolved.len() > limits.max_path_bytes
                                || resolved.split('/').count() > limits.max_path_depth
                            {
                                push_finding(
                                    &mut findings,
                                    "path_limit",
                                    Some(&raw_path),
                                    Some(index),
                                    "link target length or resolved depth exceeds its configured limit",
                                );
                                entry_safe = false;
                            }
                            if kind == "hardlink" {
                                match safe_paths.get(&resolved) {
                                    Some(target_kind) if target_kind == "file" => {
                                        planned_link = Some(canonical_target);
                                    }
                                    _ => {
                                        push_finding(
                                            &mut findings,
                                            "unresolved_hardlink",
                                            Some(&raw_path),
                                            Some(index),
                                            "hard links must reference an earlier regular file",
                                        );
                                        entry_safe = false;
                                    }
                                }
                            } else {
                                planned_link = Some(canonical_target);
                            }
                        }
                        Err(message) => {
                            push_finding(
                                &mut findings,
                                "unsafe_link",
                                Some(&raw_path),
                                Some(index),
                                message,
                            );
                            entry_safe = false;
                        }
                    }
                }
                Some(_) => {
                    push_finding(
                        &mut findings,
                        "invalid_link_encoding",
                        Some(&raw_path),
                        Some(index),
                        "link target is not valid UTF-8",
                    );
                    entry_safe = false;
                }
                None => {
                    push_finding(
                        &mut findings,
                        "unsafe_link",
                        Some(&raw_path),
                        Some(index),
                        "link entry has no target",
                    );
                    entry_safe = false;
                }
            }
        }

        if kind != "file" && parsed_entry.size != 0 {
            push_finding(
                &mut findings,
                "special_entry_data",
                Some(&raw_path),
                Some(index),
                "directories and links must not carry file payload bytes",
            );
            entry_safe = false;
        }

        if path_safe {
            if let Some(previous_kind) = destinations.get(&path) {
                push_finding(
                    &mut findings,
                    "duplicate_path",
                    Some(&path),
                    Some(index),
                    format!("destination was already declared as {previous_kind}"),
                );
                entry_safe = false;
            }
            for ancestor in ancestors(&path) {
                if let Some(ancestor_kind) = destinations.get(ancestor) {
                    if ancestor_kind != "directory" {
                        push_finding(
                            &mut findings,
                            "parent_conflict",
                            Some(&path),
                            Some(index),
                            format!("parent destination {ancestor:?} is a {ancestor_kind}"),
                        );
                        entry_safe = false;
                    }
                }
            }
            if kind != "directory" {
                let prefix = format!("{path}/");
                if let Some((descendant, _)) = destinations
                    .range(prefix.clone()..)
                    .next()
                    .filter(|(candidate, _)| candidate.starts_with(&prefix))
                {
                    push_finding(
                        &mut findings,
                        "parent_conflict",
                        Some(&path),
                        Some(index),
                        format!("non-directory destination conflicts with child {descendant:?}"),
                    );
                    entry_safe = false;
                }
            }
            destinations.insert(path.clone(), kind.clone());
            if entry_safe {
                safe_paths.insert(path.clone(), kind.clone());
            }
        }

        let entry = Entry {
            index,
            path,
            kind,
            size: parsed_entry.size,
            link_target: planned_link,
        };
        candidate_plan.push(entry.clone());
        entries.push(entry);
    }

    if !parsed.complete
        && !findings
            .iter()
            .any(|finding| finding.code == "incomplete_archive")
    {
        // Parser failures carry a precise finding; this guard protects the API
        // if a future parser return path marks the stream incomplete silently.
        if findings.is_empty() {
            push_finding(
                &mut findings,
                "incomplete_archive",
                None,
                None,
                "archive parsing did not reach a complete end marker",
            );
        }
    }
    let valid = parsed.complete && findings.is_empty();
    let extraction_plan = if valid { candidate_plan } else { Vec::new() };
    Ok(Report {
        valid,
        complete: parsed.complete,
        archive_bytes: parsed.archive_bytes,
        entries,
        extraction_plan,
        findings,
    })
}

fn push_finding(
    findings: &mut Vec<Finding>,
    code: &str,
    path: Option<&str>,
    entry_index: Option<u64>,
    message: impl Into<String>,
) {
    findings.push(Finding {
        code: code.to_owned(),
        path: path.map(str::to_owned),
        entry_index,
        message: message.into(),
    });
}

fn normalize_path(path: &str) -> Result<String, &'static str> {
    if path.is_empty() || path.contains('\0') {
        return Err("destination path is empty or contains NUL");
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err("absolute destination path");
    }
    if path.as_bytes().get(1) == Some(&b':') {
        return Err("drive-qualified destination path");
    }
    if path.contains('\\') {
        return Err("backslashes are ambiguous across extraction platforms");
    }
    if path.contains(':') {
        return Err("colon in a destination path is not portable");
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err("destination path contains a parent traversal component"),
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return Err("destination path resolves to the archive root");
    }
    Ok(parts.join("/"))
}

fn normalize_link_target(
    entry_path: &str,
    target: &str,
    hardlink: bool,
) -> Result<(String, String), &'static str> {
    if target.is_empty() || target.contains('\0') {
        return Err("link target is empty or contains NUL");
    }
    if target.starts_with('/') || target.starts_with('\\') {
        return Err("link target is absolute");
    }
    if target.as_bytes().get(1) == Some(&b':') {
        return Err("link target is drive-qualified");
    }
    if target.contains('\\') {
        return Err("backslashes are ambiguous in a link target");
    }
    if target.contains(':') {
        return Err("colon in a link target is not portable");
    }

    let mut base: Vec<&str> = if hardlink {
        Vec::new()
    } else {
        entry_path
            .rsplit_once('/')
            .map_or_else(Vec::new, |(parent, _)| parent.split('/').collect())
    };
    let parent_len = base.len();
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if base.pop().is_none() {
                    return Err("link target escapes the archive root");
                }
            }
            part => base.push(part),
        }
    }
    let resolved = base.join("/");
    if hardlink {
        if resolved.is_empty() {
            return Err("hard link target resolves to the archive root");
        }
        return Ok((resolved.clone(), resolved));
    }

    let resolved_parts: Vec<&str> = if resolved.is_empty() {
        Vec::new()
    } else {
        resolved.split('/').collect()
    };
    let parent_parts: Vec<&str> = if parent_len == 0 {
        Vec::new()
    } else {
        entry_path
            .rsplit_once('/')
            .map(|(parent, _)| parent.split('/').collect())
            .unwrap_or_default()
    };
    let common = parent_parts
        .iter()
        .zip(&resolved_parts)
        .take_while(|(left, right)| left == right)
        .count();
    let mut relative = vec![".."; parent_parts.len() - common];
    relative.extend_from_slice(&resolved_parts[common..]);
    let canonical = if relative.is_empty() {
        ".".to_owned()
    } else {
        relative.join("/")
    };
    Ok((resolved, canonical))
}

fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(|(index, _)| &path[..index])
}
