use std::{
    collections::BTreeMap,
    io::{self, BufRead, Write},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sample {
    pub pid: u32,
    pub tid: u32,
    pub event: String,
    pub weight: u64,
    pub frames: Vec<String>,
}
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_line_bytes: usize,
    pub max_frames: usize,
    pub max_frame_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line_bytes: 65_536,
            max_frames: 512,
            max_frame_bytes: 4096,
        }
    }
}
#[derive(Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub line: usize,
    pub message: String,
}

/// Parse `pid tid event weight frame;frame;...`; frames are ordered root to leaf.
pub fn parse<R: BufRead>(reader: R, limits: &Limits) -> (Vec<Sample>, Vec<Diagnostic>) {
    let (mut samples, mut errors) = (Vec::new(), Vec::new());
    for (idx, row) in reader.split(b'\n').enumerate() {
        let line = idx + 1;
        let bytes = match row {
            Ok(b) => b,
            Err(e) => {
                errors.push(Diagnostic {
                    line,
                    message: e.to_string(),
                });
                continue;
            }
        };
        if bytes.len() > limits.max_line_bytes {
            errors.push(Diagnostic {
                line,
                message: "line exceeds byte limit".into(),
            });
            continue;
        }
        let text = match std::str::from_utf8(&bytes) {
            Ok(s) => s.trim(),
            Err(_) => {
                errors.push(Diagnostic {
                    line,
                    message: "invalid UTF-8".into(),
                });
                continue;
            }
        };
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        let mut fields = text
            .splitn(5, char::is_whitespace)
            .filter(|s| !s.is_empty());
        let (pid_s, tid_s, event, weight_s, stack) = match (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) {
            (Some(a), Some(b), Some(c), Some(d), Some(e)) => (a, b, c, d, e),
            _ => {
                errors.push(Diagnostic {
                    line,
                    message: "expected pid tid event weight and frames".into(),
                });
                continue;
            }
        };
        let parsed = (
            pid_s.parse::<u32>(),
            tid_s.parse::<u32>(),
            weight_s.parse::<u64>(),
        );
        let (pid, tid, weight) = match parsed {
            (Ok(a), Ok(b), Ok(c)) => (a, b, c),
            _ => {
                errors.push(Diagnostic {
                    line,
                    message: "invalid pid, tid, or weight".into(),
                });
                continue;
            }
        };
        let frames: Vec<String> = stack
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if frames.is_empty()
            || frames.len() > limits.max_frames
            || frames.iter().any(|f| f.len() > limits.max_frame_bytes)
        {
            errors.push(Diagnostic {
                line,
                message: "invalid or over-limit frame list".into(),
            });
            continue;
        }
        samples.push(Sample {
            pid,
            tid,
            event: event.to_owned(),
            weight,
            frames,
        });
    }
    (samples, errors)
}

#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub pid: Option<u32>,
    pub tid: Option<u32>,
    pub event: Option<String>,
}
#[derive(Clone, Debug, Default)]
struct Node {
    inclusive: u64,
    self_cost: u64,
    children: BTreeMap<String, Node>,
}
#[derive(Clone, Debug, Default)]
pub struct Aggregator {
    root: Node,
}
impl Aggregator {
    pub fn add(&mut self, sample: &Sample, normalize: bool) {
        let mut node = &mut self.root;
        for frame in &sample.frames {
            let name = if normalize {
                frame.trim().to_owned()
            } else {
                frame.clone()
            };
            node = node.children.entry(name).or_default();
            node.inclusive = node.inclusive.saturating_add(sample.weight);
        }
        node.self_cost = node.self_cost.saturating_add(sample.weight);
    }
    pub fn from_samples<'a>(
        samples: impl IntoIterator<Item = &'a Sample>,
        filter: &Filter,
        normalize: bool,
    ) -> Self {
        let mut tree = Self::default();
        for s in samples {
            if filter.pid.is_none_or(|x| x == s.pid)
                && filter.tid.is_none_or(|x| x == s.tid)
                && filter.event.as_ref().is_none_or(|x| x == &s.event)
            {
                tree.add(s, normalize);
            }
        }
        tree
    }
    pub fn total(&self) -> u64 {
        self.root
            .children
            .values()
            .fold(0, |sum, n| sum.saturating_add(n.inclusive))
    }
    pub fn collapsed<W: Write>(&self, mut out: W) -> io::Result<()> {
        fn visit<W: Write>(out: &mut W, n: &Node, path: &mut Vec<String>) -> io::Result<()> {
            if n.self_cost > 0 {
                writeln!(out, "{} {}", path.join(";"), n.self_cost)?;
            }
            for (name, child) in &n.children {
                path.push(name.clone());
                visit(out, child, path)?;
                path.pop();
            }
            Ok(())
        }
        for (name, node) in &self.root.children {
            visit(&mut out, node, &mut vec![name.clone()])?;
        }
        Ok(())
    }
    pub fn json<W: Write>(&self, mut out: W) -> io::Result<()> {
        fn visit<W: Write>(
            out: &mut W,
            n: &Node,
            path: &mut Vec<String>,
            first: &mut bool,
        ) -> io::Result<()> {
            if n.self_cost > 0 {
                if !*first {
                    out.write_all(b",")?;
                }
                *first = false;
                write!(
                    out,
                    "\"{}\":{{\"inclusive\":{},\"self\":{}}}",
                    escape(&path.join(";")),
                    n.inclusive,
                    n.self_cost
                )?;
            }
            for (name, child) in &n.children {
                path.push(name.clone());
                visit(out, child, path, first)?;
                path.pop();
            }
            Ok(())
        }
        out.write_all(b"{")?;
        let mut first = true;
        for (name, node) in &self.root.children {
            visit(&mut out, node, &mut vec![name.clone()], &mut first)?;
        }
        out.write_all(b"}\n")
    }
}
fn escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
