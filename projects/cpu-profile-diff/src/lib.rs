use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{self, BufRead};

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_line_bytes: usize,
    pub max_stack_depth: usize,
    pub max_samples: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line_bytes: 16 * 1024,
            max_stack_depth: 256,
            max_samples: 1_000_000_000,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub message: String,
    pub stack: Option<String>,
}
#[derive(Clone, Debug, Default)]
pub struct Profile {
    pub stacks: BTreeMap<String, u64>,
    pub diagnostics: Vec<Diagnostic>,
    pub accepted_samples: u64,
}

/// Parses `frame;frame count` lines without retaining the input. Oversized lines are drained
/// and reported so subsequent valid records remain recoverable.
pub fn parse<R: BufRead>(reader: R, limits: &Limits) -> io::Result<Profile> {
    let mut result = Profile::default();
    for (index, item) in reader.split(b'\n').enumerate() {
        let line_no = index + 1;
        let mut bytes = Vec::new();
        let mut overlong = false;
        for byte in item? {
            if bytes.len() < limits.max_line_bytes {
                bytes.push(byte);
            } else {
                overlong = true;
            }
        }
        if overlong {
            result.diagnostics.push(Diagnostic {
                line: line_no,
                message: "line exceeds byte limit".into(),
                stack: None,
            });
            continue;
        }
        let text = match std::str::from_utf8(&bytes) {
            Ok(s) => s.trim_end_matches('\r'),
            Err(_) => {
                result.diagnostics.push(Diagnostic {
                    line: line_no,
                    message: "line is not valid UTF-8".into(),
                    stack: None,
                });
                continue;
            }
        };
        if text.trim().is_empty() {
            continue;
        }
        let Some((stack, count)) = text.rsplit_once(char::is_whitespace) else {
            result.diagnostics.push(Diagnostic {
                line: line_no,
                message: "expected folded stack followed by sample count".into(),
                stack: None,
            });
            continue;
        };
        let stack = stack.trim_end();
        if stack.is_empty() || stack.split(';').any(str::is_empty) {
            result.diagnostics.push(Diagnostic {
                line: line_no,
                message: "stack contains an empty frame".into(),
                stack: None,
            });
            continue;
        }
        if stack.split(';').count() > limits.max_stack_depth {
            result.diagnostics.push(Diagnostic {
                line: line_no,
                message: "stack exceeds depth limit".into(),
                stack: Some(stack.to_owned()),
            });
            continue;
        }
        let count: u64 = match count.parse() {
            Ok(n) if n > 0 => n,
            _ => {
                result.diagnostics.push(Diagnostic {
                    line: line_no,
                    message: "sample count must be a positive integer".into(),
                    stack: Some(stack.to_owned()),
                });
                continue;
            }
        };
        if result
            .accepted_samples
            .checked_add(count)
            .is_none_or(|n| n > limits.max_samples)
        {
            result.diagnostics.push(Diagnostic {
                line: line_no,
                message: "profile sample limit exceeded".into(),
                stack: Some(stack.to_owned()),
            });
            continue;
        }
        result.accepted_samples += count;
        *result.stacks.entry(stack.to_owned()).or_default() += count;
    }
    Ok(result)
}

#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub symbol: String,
    pub baseline: u64,
    pub candidate: u64,
    pub delta: i64,
    pub relative_delta: Option<f64>,
    pub normalized_delta: f64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Comparison {
    pub baseline_samples: u64,
    pub candidate_samples: u64,
    pub regressions: Vec<Entry>,
    pub unmatched_baseline: Vec<String>,
    pub unmatched_candidate: Vec<String>,
}
#[derive(Clone, Debug)]
pub struct Thresholds {
    pub min_absolute_delta: u64,
    pub min_relative_delta: f64,
}
impl Default for Thresholds {
    fn default() -> Self {
        Self {
            min_absolute_delta: 1,
            min_relative_delta: 0.0,
        }
    }
}

/// Attributes inclusive cost to each function and full call path. Function rows are explicitly
/// labeled `function:` so they cannot collide with a path having the same spelling.
pub fn compare(base: &Profile, cand: &Profile, thresholds: &Thresholds) -> Comparison {
    let mut b = BTreeMap::<String, u64>::new();
    let mut c = BTreeMap::<String, u64>::new();
    for (profile, out) in [(base, &mut b), (cand, &mut c)] {
        for (stack, count) in &profile.stacks {
            let frames: Vec<&str> = stack.split(';').collect();
            for frame in &frames {
                let function = out.entry(format!("function:{frame}")).or_default();
                *function = function.saturating_add(*count);
            }
            for end in 1..=frames.len() {
                let path = out
                    .entry(format!("path:{}", frames[..end].join(";")))
                    .or_default();
                *path = path.saturating_add(*count);
            }
        }
    }
    let keys: std::collections::BTreeSet<_> = b.keys().chain(c.keys()).cloned().collect();
    let mut regressions = Vec::new();
    let mut unmatched_baseline = Vec::new();
    let mut unmatched_candidate = Vec::new();
    for key in keys {
        let bv = b.get(&key).copied().unwrap_or(0);
        let cv = c.get(&key).copied().unwrap_or(0);
        if bv == 0 {
            unmatched_candidate.push(key.clone());
        }
        if cv == 0 {
            unmatched_baseline.push(key.clone());
        }
        let delta = cv as i128 - bv as i128;
        let rel = if bv == 0 {
            None
        } else {
            Some(delta as f64 / bv as f64)
        };
        if delta <= 0
            || delta < thresholds.min_absolute_delta as i128
            || rel.is_some_and(|r| r < thresholds.min_relative_delta)
        {
            continue;
        }
        let bn = if base.accepted_samples == 0 {
            0.0
        } else {
            bv as f64 / base.accepted_samples as f64
        };
        let cn = if cand.accepted_samples == 0 {
            0.0
        } else {
            cv as f64 / cand.accepted_samples as f64
        };
        regressions.push(Entry {
            symbol: key,
            baseline: bv,
            candidate: cv,
            delta: delta as i64,
            relative_delta: rel,
            normalized_delta: cn - bn,
        });
    }
    regressions.sort_by(|a, b| {
        b.delta
            .cmp(&a.delta)
            .then_with(|| b.normalized_delta.total_cmp(&a.normalized_delta))
            .then_with(|| a.symbol.cmp(&b.symbol))
    });
    Comparison {
        baseline_samples: base.accepted_samples,
        candidate_samples: cand.accepted_samples,
        regressions,
        unmatched_baseline,
        unmatched_candidate,
    }
}
