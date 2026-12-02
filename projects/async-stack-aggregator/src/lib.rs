use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::BufRead;

pub const MAX_LINE_BYTES: usize = 1 << 20;
pub const MAX_RECORDS: usize = 1_000_000;
pub const MAX_FRAMES: usize = 512;
pub const MAX_FRAME_BYTES: usize = 4096;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    pub timestamp: u64,
    pub weight: u64,
    pub frames: Vec<String>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub message: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct PathCost {
    pub stack: String,
    pub inclusive: u64,
    pub self_cost: u64,
    pub samples: u64,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub paths: Vec<PathCost>,
    pub diagnostics: Vec<Diagnostic>,
    pub total_weight: u64,
}
#[derive(Clone, Debug, Default)]
pub struct Window {
    pub start: Option<u64>,
    pub end: Option<u64>,
}

pub fn read_samples<R: BufRead>(reader: R) -> (Vec<(usize, Sample)>, Vec<Diagnostic>) {
    let mut samples = Vec::new();
    let mut diagnostics = Vec::new();
    for (index, result) in reader.split(b'\n').enumerate() {
        let line = index + 1;
        let bytes = match result {
            Ok(v) => v,
            Err(e) => {
                diagnostics.push(Diagnostic {
                    line,
                    message: format!("read error: {e}"),
                });
                break;
            }
        };
        if bytes.is_empty() {
            continue;
        }
        if bytes.len() > MAX_LINE_BYTES {
            diagnostics.push(Diagnostic {
                line,
                message: "line exceeds byte limit".into(),
            });
            continue;
        }
        let parsed: Result<Sample, _> = serde_json::from_slice(&bytes);
        let sample = match parsed {
            Ok(s) => s,
            Err(e) => {
                diagnostics.push(Diagnostic {
                    line,
                    message: format!("invalid record: {e}"),
                });
                continue;
            }
        };
        let issue = if sample.weight == 0 {
            Some("weight must be positive")
        } else if sample.frames.is_empty() || sample.frames.len() > MAX_FRAMES {
            Some("frame count is outside 1..=512")
        } else if sample.frames.iter().any(|f| {
            f.trim().is_empty() || f.len() > MAX_FRAME_BYTES || f.contains(';') || f.contains('\n')
        }) {
            Some("frame is empty, too long, or contains folded-stack delimiter")
        } else {
            None
        };
        if let Some(message) = issue {
            diagnostics.push(Diagnostic {
                line,
                message: message.into(),
            });
            continue;
        }
        if samples.len() >= MAX_RECORDS {
            diagnostics.push(Diagnostic {
                line,
                message: "record limit exceeded".into(),
            });
            break;
        }
        samples.push((line, sample));
    }
    (samples, diagnostics)
}

pub fn aggregate<R: BufRead>(reader: R, window: &Window, top: usize) -> Report {
    let (samples, mut diagnostics) = read_samples(reader);
    let mut intern: HashMap<String, usize> = HashMap::new();
    let mut names = Vec::new();
    let mut costs: BTreeMap<Vec<usize>, (u64, u64, u64)> = BTreeMap::new();
    let mut total = 0u64;
    for (line, sample) in samples {
        if window.start.is_some_and(|x| sample.timestamp < x)
            || window.end.is_some_and(|x| sample.timestamp > x)
        {
            continue;
        }
        let mut path = Vec::with_capacity(sample.frames.len());
        for frame in sample.frames {
            let id = *intern.entry(frame.clone()).or_insert_with(|| {
                names.push(frame);
                names.len() - 1
            });
            path.push(id);
        }
        let prefix_overflow = (1..=path.len()).any(|n| {
            costs.get(&path[..n]).is_some_and(|v| {
                v.0.checked_add(sample.weight).is_none() || v.2.checked_add(1).is_none()
            })
        });
        let terminal_overflow = costs
            .get(&path)
            .is_some_and(|v| v.1.checked_add(sample.weight).is_none());
        let total_next = total.checked_add(sample.weight);
        if prefix_overflow || terminal_overflow || total_next.is_none() {
            diagnostics.push(Diagnostic {
                line,
                message: "cost overflow".into(),
            });
            continue;
        }
        for n in 1..=path.len() {
            let entry = costs.entry(path[..n].to_vec()).or_default();
            entry.0 += sample.weight;
            entry.2 += 1;
        }
        costs.entry(path).or_default().1 += sample.weight;
        total = total_next.unwrap();
    }
    let mut paths: Vec<PathCost> = costs
        .into_iter()
        .map(|(p, (inclusive, self_cost, samples))| PathCost {
            stack: p
                .iter()
                .map(|i| names[*i].as_str())
                .collect::<Vec<_>>()
                .join(";"),
            inclusive,
            self_cost,
            samples,
        })
        .collect();
    paths.sort_by(|a, b| {
        b.inclusive
            .cmp(&a.inclusive)
            .then_with(|| a.stack.cmp(&b.stack))
    });
    paths.truncate(top);
    Report {
        paths,
        diagnostics,
        total_weight: total,
    }
}

pub fn folded(report: &Report) -> String {
    let mut rows: Vec<_> = report
        .paths
        .iter()
        .map(|p| (p.stack.as_str(), p.self_cost))
        .filter(|(_, w)| *w > 0)
        .collect();
    rows.sort_by(|a, b| a.0.cmp(b.0));
    rows.into_iter()
        .map(|(s, w)| format!("{s} {w}\n"))
        .collect()
}
