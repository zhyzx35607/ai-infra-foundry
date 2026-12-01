use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub artifacts: Vec<Requirement>,
    #[serde(default)]
    pub features: BTreeMap<String, bool>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Requirement {
    pub identity: String,
    pub kind: String,
    pub version: String,
    #[serde(default)]
    pub optional_feature: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Registry {
    pub schema_version: u32,
    pub artifacts: Vec<Artifact>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artifact {
    pub identity: String,
    pub kind: String,
    pub version: String,
    pub digest: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lockfile {
    pub schema_version: u32,
    pub artifacts: Vec<Artifact>,
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Json(serde_json::Error),
    Invalid(String),
}
impl From<std::io::Error> for Error {
    fn from(v: std::io::Error) -> Self {
        Self::Io(v)
    }
}
impl From<serde_json::Error> for Error {
    fn from(v: serde_json::Error) -> Self {
        Self::Json(v)
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Json(e) => write!(f, "{e}"),
            Self::Invalid(e) => write!(f, "{e}"),
        }
    }
}
impl std::error::Error for Error {}

pub fn parse_manifest(path: &Path) -> Result<Manifest, Error> {
    let m: Manifest = serde_json::from_slice(&fs::read(path)?)?;
    if m.schema_version != 1 {
        return Err(Error::Invalid(format!(
            "unsupported manifest schema version {}",
            m.schema_version
        )));
    }
    Ok(m)
}
pub fn parse_registry(path: &Path) -> Result<Registry, Error> {
    let r: Registry = serde_json::from_slice(&fs::read(path)?)?;
    if r.schema_version != 1 {
        return Err(Error::Invalid(format!(
            "unsupported registry schema version {}",
            r.schema_version
        )));
    }
    Ok(r)
}

fn version(v: &str) -> Result<(u64, u64, u64), Error> {
    let core = v.split_once('-').map_or(v, |(a, _)| a);
    let mut p = core.split('.');
    let parsed = (p.next(), p.next(), p.next());
    let out = match parsed {
        (Some(a), Some(b), Some(c)) if p.next().is_none() => (a.parse(), b.parse(), c.parse()),
        _ => return Err(Error::Invalid(format!("invalid semantic version {v}"))),
    };
    match out {
        (Ok(a), Ok(b), Ok(c)) => Ok((a, b, c)),
        _ => Err(Error::Invalid(format!("invalid semantic version {v}"))),
    }
}
fn satisfies(actual: &str, constraint: &str) -> Result<bool, Error> {
    let a = version(actual)?;
    for term in constraint.split(',').map(str::trim) {
        let (op, v) = if let Some(x) = term.strip_prefix(">=") {
            (">=", x)
        } else if let Some(x) = term.strip_prefix("<=") {
            ("<=", x)
        } else if let Some(x) = term.strip_prefix('>') {
            (">", x)
        } else if let Some(x) = term.strip_prefix('<') {
            ("<", x)
        } else if let Some(x) = term.strip_prefix('=') {
            ("=", x)
        } else if let Some(x) = term.strip_prefix('^') {
            ("^", x)
        } else if let Some(x) = term.strip_prefix('~') {
            ("~", x)
        } else {
            ("=", term)
        };
        let b = version(v.trim())?;
        let ok = match op {
            ">=" => a >= b,
            "<=" => a <= b,
            ">" => a > b,
            "<" => a < b,
            "^" => {
                a >= b
                    && if b.0 > 0 {
                        a.0 == b.0
                    } else if b.1 > 0 {
                        a.0 == 0 && a.1 == b.1
                    } else {
                        a.0 == 0 && a.1 == 0 && a.2 == b.2
                    }
            }
            "~" => a >= b && a.0 == b.0 && a.1 == b.1,
            _ => a == b,
        };
        if !ok {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn resolve(manifest: &Manifest, registries: &[Registry]) -> Result<Lockfile, Error> {
    if manifest.schema_version != 1 {
        return Err(Error::Invalid(format!(
            "unsupported manifest schema version {}",
            manifest.schema_version
        )));
    }
    let mut all: Vec<Artifact> = registries
        .iter()
        .flat_map(|r| r.artifacts.clone())
        .collect();
    all.sort_by(|a, b| {
        (&a.identity, &a.version, &a.digest).cmp(&(&b.identity, &b.version, &b.digest))
    });
    let mut output = BTreeMap::<String, Artifact>::new();
    for req in &manifest.artifacts {
        if let Some(f) = &req.optional_feature {
            if !manifest.features.get(f).copied().unwrap_or(false) {
                continue;
            }
        }
        let candidates: Vec<_> = all
            .iter()
            .filter(|a| a.identity == req.identity && a.kind == req.kind)
            .collect();
        let eligible: Vec<_> = candidates
            .iter()
            .filter_map(|a| match satisfies(&a.version, &req.version) {
                Ok(true) => Some(Ok(*a)),
                Ok(false) => None,
                Err(e) => Some(Err(e)),
            })
            .collect::<Result<_, _>>()?;
        if eligible.is_empty() {
            let seen = candidates
                .iter()
                .map(|a| a.version.as_str())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
                .join(", ");
            return Err(Error::Invalid(format!(
                "conflict for {} ({}): constraint {}; available versions [{}]",
                req.identity, req.kind, req.version, seen
            )));
        }
        let best = *eligible
            .iter()
            .max_by_key(|a| version(&a.version).unwrap())
            .unwrap();
        if let Some(prev) = output.get(&req.identity) {
            if prev.version != best.version || prev.digest != best.digest {
                return Err(Error::Invalid(format!(
                    "conflict for {}: requirements select {} and {}",
                    req.identity, prev.version, best.version
                )));
            }
        }
        output.insert(req.identity.clone(), best.clone());
    }
    Ok(Lockfile {
        schema_version: 1,
        artifacts: output.into_values().collect(),
    })
}
pub fn canonical(lock: &Lockfile) -> Result<Vec<u8>, Error> {
    let mut bytes = serde_json::to_vec_pretty(lock)?;
    bytes.push(b'\n');
    Ok(bytes)
}
pub fn verify(lock_path: &Path, registries: &[Registry]) -> Result<Lockfile, Error> {
    let lock: Lockfile = serde_json::from_slice(&fs::read(lock_path)?)?;
    if lock.schema_version != 1 {
        return Err(Error::Invalid(format!(
            "unsupported lock schema version {}",
            lock.schema_version
        )));
    }
    let mut ids = BTreeSet::new();
    for a in &lock.artifacts {
        if !ids.insert(a.identity.clone()) {
            return Err(Error::Invalid(format!("duplicate identity {}", a.identity)));
        }
    }
    for a in &lock.artifacts {
        let found = registries.iter().flat_map(|r| &r.artifacts).any(|x| {
            x.identity == a.identity
                && x.kind == a.kind
                && x.version == a.version
                && x.digest == a.digest
        });
        if !found {
            return Err(Error::Invalid(format!(
                "integrity mismatch or missing artifact {}@{} digest {}",
                a.identity, a.version, a.digest
            )));
        }
    }
    Ok(lock)
}
