use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Escape {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub function: String,
    pub expression: String,
    pub reason: String,
    pub confidence: Confidence,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    High,
    Medium,
    Low,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub line: usize,
    pub message: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Report {
    pub escapes: Vec<Escape>,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn parse(input: &str) -> Report {
    let mut report = Report::default();
    let mut function = String::new();
    for (idx, raw) in input.lines().enumerate() {
        let line = raw.trim();
        if let Some(f) = line.strip_prefix("# ") {
            function = f.trim().to_string();
            continue;
        }
        if !line.contains("escape")
            && !line.contains("leaking param:")
            && !line.contains("moved to heap:")
        {
            continue;
        }
        let location = line.match_indices(": ").find_map(|(index, _)| {
            let loc = &line[..index];
            let (file_line, column) = loc.rsplit_once(':')?;
            let (_, line_no) = file_line.rsplit_once(':')?;
            if line_no.parse::<u32>().is_ok() && column.parse::<u32>().is_ok() {
                Some((loc, &line[index + 2..]))
            } else {
                None
            }
        });
        let Some((loc, detail)) = location else {
            report.diagnostics.push(Diagnostic {
                line: idx + 1,
                message: "escape diagnostic has no valid source location".into(),
            });
            continue;
        };
        let Some((file_line, col)) = loc.rsplit_once(':') else {
            report.diagnostics.push(Diagnostic {
                line: idx + 1,
                message: "unrecognized source location".into(),
            });
            continue;
        };
        let Some((file, ln)) = file_line.rsplit_once(':') else {
            report.diagnostics.push(Diagnostic {
                line: idx + 1,
                message: "unrecognized source location".into(),
            });
            continue;
        };
        let (Ok(line_no), Ok(column)) = (ln.parse::<u32>(), col.parse::<u32>()) else {
            report.diagnostics.push(Diagnostic {
                line: idx + 1,
                message: "invalid source coordinates".into(),
            });
            continue;
        };
        let reason = if detail.contains("escapes to heap") {
            "escapes to heap"
        } else if detail.contains("leaking param:") {
            "leaking parameter"
        } else {
            "moved to heap"
        };
        let expression = detail
            .split_once(" escapes to heap")
            .map(|x| x.0)
            .or_else(|| detail.split_once(" leaking param:").map(|x| x.0))
            .or_else(|| detail.split_once(" moved to heap:").map(|x| x.0))
            .unwrap_or(detail)
            .trim()
            .to_string();
        report.escapes.push(Escape {
            file: file.into(),
            line: line_no,
            column,
            function: function.clone(),
            expression,
            reason: reason.into(),
            confidence: if function.is_empty() {
                Confidence::Medium
            } else {
                Confidence::High
            },
        });
    }
    report.escapes.sort_by(|a, b| {
        (&a.file, a.line, a.column, &a.function, &a.expression).cmp(&(
            &b.file,
            b.line,
            b.column,
            &b.function,
            &b.expression,
        ))
    });
    report
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    New,
    Removed,
    Changed,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Change {
    pub kind: ChangeKind,
    pub before: Option<Escape>,
    pub after: Option<Escape>,
}
fn key(e: &Escape) -> (String, u32, u32, String) {
    (e.file.clone(), e.line, e.column, e.function.clone())
}
pub fn compare(before: &Report, after: &Report) -> Vec<Change> {
    let a: BTreeMap<_, _> = before.escapes.iter().map(|e| (key(e), e)).collect();
    let b: BTreeMap<_, _> = after.escapes.iter().map(|e| (key(e), e)).collect();
    let mut out = Vec::new();
    for (k, old) in &a {
        match b.get(k) {
            None => out.push(Change {
                kind: ChangeKind::Removed,
                before: Some((*old).clone()),
                after: None,
            }),
            Some(new) if *old != *new => out.push(Change {
                kind: ChangeKind::Changed,
                before: Some((*old).clone()),
                after: Some((**new).clone()),
            }),
            _ => (),
        }
    }
    for (k, new) in &b {
        if !a.contains_key(k) {
            out.push(Change {
                kind: ChangeKind::New,
                before: None,
                after: Some((*new).clone()),
            });
        }
    }
    out
}
