use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Json(serde_json::Error),
    Model(String),
    Invalid(String),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Json(e) => write!(f, "{e}"),
            Self::Model(e) | Self::Invalid(e) => f.write_str(e),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Protocol {
    pub initial: String,
    pub states: Vec<String>,
    pub messages: Vec<String>,
    pub transitions: Vec<Transition>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Transition {
    pub from: String,
    pub message: String,
    pub to: String,
    #[serde(default)]
    pub guard: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
}
impl Protocol {
    pub fn validate(&self) -> Result<(), Error> {
        let states: BTreeSet<_> = self.states.iter().collect();
        let msgs: BTreeSet<_> = self.messages.iter().collect();
        if !states.contains(&self.initial) {
            return Err(Error::Model("initial state is undeclared".into()));
        }
        if states.len() != self.states.len() || msgs.len() != self.messages.len() {
            return Err(Error::Model("duplicate state or message".into()));
        }
        for t in &self.transitions {
            if !states.contains(&t.from) || !states.contains(&t.to) || !msgs.contains(&t.message) {
                return Err(Error::Model(format!(
                    "transition references unknown symbol: {} --{}--> {}",
                    t.from, t.message, t.to
                )));
            }
        }
        let mut pairs = BTreeSet::new();
        for t in &self.transitions {
            if !pairs.insert((&t.from, &t.message)) {
                return Err(Error::Model(format!(
                    "ambiguous transition for {} / {}",
                    t.from, t.message
                )));
            }
        }
        Ok(())
    }
    fn transition(&self, state: &str, msg: &str) -> Option<&Transition> {
        self.transitions
            .iter()
            .find(|t| t.from == state && t.message == msg)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Frame {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<BTreeMap<String, String>>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Case {
    pub seed: u64,
    pub mode: String,
    pub frames: Vec<Frame>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Run {
    pub valid: bool,
    pub final_state: String,
    pub failed_at: Option<usize>,
    pub coverage: Coverage,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Coverage {
    pub states: BTreeSet<String>,
    pub transitions: BTreeSet<String>,
}
impl Coverage {
    pub fn merge(&mut self, other: &Self) {
        self.states.extend(other.states.iter().cloned());
        self.transitions.extend(other.transitions.iter().cloned());
    }
}
pub fn replay(p: &Protocol, frames: &[Frame]) -> Run {
    let mut state = p.initial.clone();
    let mut cov = Coverage::default();
    cov.states.insert(state.clone());
    for (i, f) in frames.iter().enumerate() {
        let Some(t) = p
            .transition(&state, &f.message)
            .filter(|t| guard_enabled(t, f))
        else {
            return Run {
                valid: false,
                final_state: state,
                failed_at: Some(i),
                coverage: cov,
            };
        };
        state = t.to.clone();
        cov.states.insert(state.clone());
        cov.transitions
            .insert(format!("{}:{}:{}", t.from, t.message, t.to));
    }
    Run {
        valid: true,
        final_state: state,
        failed_at: None,
        coverage: cov,
    }
}
fn guard_enabled(t: &Transition, frame: &Frame) -> bool {
    match t.guard.as_deref() {
        None | Some("") => true,
        Some(g) if g.starts_with("field:") => {
            let Some((key, value)) = g[6..].split_once('=') else {
                return false;
            };
            frame
                .fields
                .as_ref()
                .and_then(|m| m.get(key))
                .is_some_and(|v| v == value)
        }
        Some(g) => frame
            .fields
            .as_ref()
            .and_then(|m| m.get(g))
            .is_some_and(|v| v == "true"),
    }
}
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn index(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
}
pub fn generate(p: &Protocol, seed: u64, length: usize, mutations: usize) -> Result<Case, Error> {
    p.validate()?;
    if p.messages.is_empty() {
        return Err(Error::Model("at least one message is required".into()));
    }
    let mut rng = Rng(seed);
    let mut state = p.initial.clone();
    let mut frames = Vec::with_capacity(length);
    for _ in 0..length {
        let valid: Vec<_> = p
            .messages
            .iter()
            .filter(|m| p.transition(&state, m).is_some())
            .collect();
        if valid.is_empty() {
            break;
        }
        let msg = valid[rng.index(valid.len())];
        let fields = p
            .transition(&state, msg)
            .and_then(|t| t.guard.as_ref())
            .map(|g| {
                let mut fields = BTreeMap::new();
                if let Some(rest) = g.strip_prefix("field:") {
                    if let Some((key, value)) = rest.split_once('=') {
                        fields.insert(key.to_string(), value.to_string());
                    }
                } else if !g.is_empty() {
                    fields.insert(g.clone(), "true".into());
                }
                fields
            });
        frames.push(Frame {
            message: msg.clone(),
            state: Some(state.clone()),
            fields,
        });
        if let Some(t) = p.transition(&state, msg) {
            state = t.to.clone()
        }
    }
    for _ in 0..mutations.min(frames.len()) {
        let i = rng.index(frames.len());
        frames[i].message = p.messages[rng.index(p.messages.len())].clone();
    }
    Ok(Case {
        seed,
        mode: if mutations == 0 { "valid" } else { "mutated" }.into(),
        frames,
    })
}
pub fn minimize(p: &Protocol, frames: &[Frame]) -> Vec<Frame> {
    let base = replay(p, frames);
    if base.valid {
        return frames.to_vec();
    }
    let predicate = |xs: &[Frame]| {
        let r = replay(p, xs);
        !r.valid
    };
    let mut out = frames.to_vec();
    let mut granularity = 2;
    while !out.is_empty() {
        let chunk = out.len().div_ceil(granularity);
        let mut reduced = false;
        for start in (0..out.len()).step_by(chunk) {
            let end = (start + chunk).min(out.len());
            let mut candidate = out.clone();
            candidate.drain(start..end);
            if predicate(&candidate) {
                out = candidate;
                granularity = granularity.saturating_sub(1).max(2);
                reduced = true;
                break;
            }
        }
        if !reduced {
            if granularity >= out.len() {
                break;
            }
            granularity = (granularity * 2).min(out.len())
        }
    }
    out
}
pub fn read_jsonl<R: std::io::BufRead>(reader: R) -> Result<Vec<Frame>, Error> {
    reader
        .lines()
        .enumerate()
        .filter_map(|(i, l)| match l {
            Ok(s) if s.trim().is_empty() => None,
            Ok(s) => Some(
                serde_json::from_str(&s)
                    .map_err(|e| Error::Invalid(format!("line {}: {e}", i + 1))),
            ),
            Err(e) => Some(Err(Error::Io(e))),
        })
        .collect()
}
pub fn write_jsonl<W: std::io::Write>(mut w: W, frames: &[Frame]) -> Result<(), Error> {
    for f in frames {
        serde_json::to_writer(&mut w, f)?;
        w.write_all(b"\n")?
    }
    Ok(())
}
pub fn coverage_json(runs: &[Run]) -> BTreeMap<&'static str, usize> {
    let mut c = Coverage::default();
    for r in runs {
        c.merge(&r.coverage)
    }
    BTreeMap::from([
        ("states", c.states.len()),
        ("transitions", c.transitions.len()),
    ])
}
#[cfg(test)]
mod tests {
    use super::*;
    fn model() -> Protocol {
        Protocol {
            initial: "new".into(),
            states: vec!["new".into(), "open".into(), "closed".into()],
            messages: vec!["hello".into(), "data".into(), "bye".into()],
            transitions: vec![
                Transition {
                    from: "new".into(),
                    message: "hello".into(),
                    to: "open".into(),
                    guard: None,
                    action: Some("allocate".into()),
                },
                Transition {
                    from: "open".into(),
                    message: "data".into(),
                    to: "open".into(),
                    guard: Some("authorized".into()),
                    action: None,
                },
                Transition {
                    from: "open".into(),
                    message: "bye".into(),
                    to: "closed".into(),
                    guard: None,
                    action: None,
                },
            ],
        }
    }
    #[test]
    fn seeded_paths_and_reducer_are_deterministic() {
        let p = model();
        let a = generate(&p, 42, 12, 3).unwrap();
        assert_eq!(a, generate(&p, 42, 12, 3).unwrap());
        let bad = vec![
            Frame {
                message: "hello".into(),
                state: None,
                fields: None,
            },
            Frame {
                message: "data".into(),
                state: None,
                fields: None,
            },
            Frame {
                message: "bad".into(),
                state: None,
                fields: None,
            },
            Frame {
                message: "bye".into(),
                state: None,
                fields: None,
            },
        ];
        let small = minimize(&p, &bad);
        assert_eq!(small.len(), 1);
        assert!(!replay(&p, &small).valid);
        assert!(
            replay(
                &p,
                &[
                    Frame {
                        message: "hello".into(),
                        state: None,
                        fields: None
                    },
                    Frame {
                        message: "data".into(),
                        state: None,
                        fields: Some(BTreeMap::from([("authorized".into(), "true".into())]))
                    }
                ]
            )
            .coverage
            .transitions
            .len()
                == 2
        )
    }
}
