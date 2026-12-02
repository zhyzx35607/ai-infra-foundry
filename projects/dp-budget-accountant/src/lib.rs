use serde::{Deserialize, Serialize};
use std::{
    fmt,
    io::{BufRead, Cursor},
};

pub const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_LINE_BYTES: usize = 1024 * 1024;
const RDP_ORDER: u32 = 16;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub target_delta: f64,
    pub target_epsilon: Option<f64>,
    pub releases: Vec<Release>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    pub id: String,
    pub count: u32,
    pub adjacency: Adjacency,
    pub mechanism: Mechanism,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Adjacency {
    AddRemove,
    ReplaceOne,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Mechanism {
    Gaussian {
        sigma: f64,
        sampling_rate: Option<f64>,
    },
    RandomizedResponse {
        epsilon: f64,
    },
}
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub method: &'static str,
    pub target_delta: f64,
    pub target_epsilon: Option<f64>,
    pub total_epsilon: f64,
    pub feasible: bool,
    pub releases: Vec<ReleaseBound>,
    pub dominant: Vec<String>,
    pub diagnostics: Vec<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct ReleaseBound {
    pub id: String,
    pub count: u32,
    pub epsilon: f64,
    pub cumulative_epsilon: f64,
}
#[derive(Debug)]
pub enum Error {
    Invalid(String),
    Json(serde_json::Error),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "{s}"),
            Self::Json(e) => write!(f, "{e}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

fn validate(s: &Schedule) -> Result<(), Error> {
    if !s.target_delta.is_finite() || !(0.0..1.0).contains(&s.target_delta) {
        return Err(Error::Invalid(
            "target_delta must be finite and in (0,1)".into(),
        ));
    }
    if s.releases.is_empty() || s.releases.len() > 10000 {
        return Err(Error::Invalid(
            "releases must contain 1..=10000 entries".into(),
        ));
    }
    if s.target_epsilon.is_some_and(|x| !x.is_finite() || x <= 0.0) {
        return Err(Error::Invalid(
            "target_epsilon must be finite and positive".into(),
        ));
    }
    let mut ids = std::collections::HashSet::new();
    for r in &s.releases {
        if r.id.trim().is_empty()
            || r.id.len() > 128
            || r.count == 0
            || r.count > 1_000_000
            || !ids.insert(&r.id)
        {
            return Err(Error::Invalid(
                "release ids must be unique and release id/count must be bounded".into(),
            ));
        }
        match r.mechanism {
            Mechanism::Gaussian {
                sigma,
                sampling_rate,
            } => {
                if !sigma.is_finite() || sigma <= 0.0 {
                    return Err(Error::Invalid(format!("{}: sigma must be positive", r.id)));
                }
                if sampling_rate.is_some_and(|q| !q.is_finite() || q <= 0.0 || q > 1.0) {
                    return Err(Error::Invalid(format!(
                        "{}: sampling_rate must be in (0,1]",
                        r.id
                    )));
                }
            }
            Mechanism::RandomizedResponse { epsilon } => {
                if !epsilon.is_finite() || epsilon < 0.0 {
                    return Err(Error::Invalid(format!(
                        "{}: epsilon must be nonnegative",
                        r.id
                    )));
                }
            }
        }
    }
    Ok(())
}
fn log_add(a: f64, b: f64) -> f64 {
    let m = a.max(b);
    if m.is_infinite() {
        m
    } else {
        m + ((a - m).exp() + (b - m).exp()).ln()
    }
}
fn log_binomial(n: u32, k: u32) -> f64 {
    (1..=k).map(|i| ((n + 1 - i) as f64 / i as f64).ln()).sum()
}
fn rdp(r: &Release) -> f64 {
    match r.mechanism {
        Mechanism::Gaussian {
            sigma,
            sampling_rate,
        } => {
            let sensitivity = if matches!(r.adjacency, Adjacency::AddRemove) {
                1.0
            } else {
                2.0
            };
            let q = sampling_rate.unwrap_or(1.0);
            let alpha = RDP_ORDER;
            if q == 1.0 {
                alpha as f64 * sensitivity * sensitivity
                    / (2.0 * sigma * sigma)
                    / (alpha as f64 - 1.0)
            } else {
                let mut sum = f64::NEG_INFINITY;
                for j in 0..=alpha {
                    let term = log_binomial(alpha, j)
                        + j as f64 * q.ln()
                        + (alpha - j) as f64 * (1.0 - q).ln()
                        + ((j * j - j) as f64 * sensitivity * sensitivity / (2.0 * sigma * sigma));
                    sum = log_add(sum, term);
                }
                sum / (alpha as f64 - 1.0)
            }
        }
        Mechanism::RandomizedResponse { epsilon } => epsilon,
    }
}
pub fn compose(s: &Schedule, method: &str) -> Result<Report, Error> {
    validate(s)?;
    if method != "basic" && method != "renyi" {
        return Err(Error::Invalid("method must be basic or renyi".into()));
    }
    let total_releases: u64 = s.releases.iter().map(|r| r.count as u64).sum();
    let delta_per_release = s.target_delta / total_releases as f64;
    let mut parts = Vec::new();
    let mut total = 0.0;
    for r in &s.releases {
        let per = if method == "basic" {
            match r.mechanism {
                Mechanism::Gaussian { sigma, .. } => {
                    let d = if matches!(r.adjacency, Adjacency::ReplaceOne) {
                        2.0
                    } else {
                        1.0
                    };
                    d / sigma * (2.0 * (1.25 / delta_per_release).ln()).sqrt()
                }
                Mechanism::RandomizedResponse { epsilon } => epsilon,
            }
        } else {
            rdp(r) + s.target_delta.ln() / (RDP_ORDER as f64 - 1.0)
        };
        let e = per * r.count as f64;
        total += e;
        parts.push(ReleaseBound {
            id: r.id.clone(),
            count: r.count,
            epsilon: e,
            cumulative_epsilon: total,
        });
    }
    let mut ranked = parts.clone();
    ranked.sort_by(|a, b| {
        b.epsilon
            .total_cmp(&a.epsilon)
            .then_with(|| a.id.cmp(&b.id))
    });
    let dominant = ranked.into_iter().take(3).map(|x| x.id).collect();
    let feasible = s.target_epsilon.is_none_or(|t| total <= t);
    let diagnostics = if feasible {
        Vec::new()
    } else {
        vec![format!(
            "total epsilon {:.6} exceeds target {:.6}",
            total,
            s.target_epsilon.unwrap()
        )]
    };
    Ok(Report {
        method: if method == "basic" {
            "basic_sequential"
        } else {
            "renyi_order_16"
        },
        target_delta: s.target_delta,
        target_epsilon: s.target_epsilon,
        total_epsilon: total,
        feasible,
        releases: parts,
        dominant,
        diagnostics,
    })
}
pub fn parse(input: &str) -> Result<Schedule, Error> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(Error::Invalid("input exceeds 8 MiB".into()));
    }
    let s: Schedule = serde_json::from_str(input)?;
    validate(&s)?;
    Ok(s)
}
pub fn parse_jsonl(input: &str) -> Result<Schedule, Error> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(Error::Invalid("input exceeds 8 MiB".into()));
    }
    let lines = Cursor::new(input.as_bytes()).lines();
    let mut schedules = Vec::new();
    for line in lines {
        let line = line.map_err(|e| Error::Invalid(e.to_string()))?;
        if line.len() > MAX_LINE_BYTES {
            return Err(Error::Invalid("JSONL line exceeds 1 MiB".into()));
        }
        if line.trim().is_empty() {
            continue;
        }
        schedules.push(parse(&line)?);
        if schedules.len() > 10000 {
            return Err(Error::Invalid(
                "JSONL contains more than 10000 schedules".into(),
            ));
        }
    }
    if schedules.len() != 1 {
        return Err(Error::Invalid(
            "JSONL input must contain exactly one schedule record".into(),
        ));
    }
    Ok(schedules.remove(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    const INPUT: &str = r#"{"target_delta":0.00001,"target_epsilon":1.0,"releases":[{"id":"g","count":2,"adjacency":"add_remove","mechanism":{"type":"gaussian","sigma":10.0}},{"id":"rr","count":3,"adjacency":"replace_one","mechanism":{"type":"randomized_response","epsilon":0.1}}]}"#;
    #[test]
    fn mechanisms_composition_and_reports() {
        let s = parse(INPUT).unwrap();
        let b = compose(&s, "basic").unwrap();
        assert!(b.total_epsilon > 0.3);
        assert_eq!(b.releases.len(), 2);
        assert_eq!(b.releases[1].cumulative_epsilon, b.total_epsilon);
        assert!(!b.feasible);
        assert_eq!(
            b.dominant[0],
            b.releases
                .iter()
                .max_by(|a, c| a.epsilon.total_cmp(&c.epsilon))
                .unwrap()
                .id
        );
        assert!(!b.diagnostics.is_empty());
        let r = compose(&s, "renyi").unwrap();
        assert!(r.total_epsilon.is_finite());
        assert!(rdp(&s.releases[0]) > 0.0);
    }
    #[test]
    fn adjacency_and_sampling_change_gaussian_bound() {
        let mut s = parse(INPUT).unwrap();
        let base = rdp(&s.releases[0]);
        s.releases[0].adjacency = Adjacency::ReplaceOne;
        assert!(rdp(&s.releases[0]) > base);
        s.releases[0].adjacency = Adjacency::AddRemove;
        if let Mechanism::Gaussian { sampling_rate, .. } = &mut s.releases[0].mechanism {
            *sampling_rate = Some(0.1)
        }
        assert!(rdp(&s.releases[0]) < base);
    }
    #[test]
    fn bounded_json_and_jsonl_validation() {
        assert!(parse(&format!("{} ", " ".repeat(MAX_INPUT_BYTES))).is_err());
        assert!(parse_jsonl(&format!("{}\n", INPUT)).is_ok());
        assert!(parse_jsonl(&format!("{}\n{}", INPUT, INPUT)).is_err());
        let bad = INPUT.replace("\"id\":\"rr\"", "\"id\":\"g\"");
        assert!(parse(&bad).is_err());
    }
}
