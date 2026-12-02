use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Version(Vec<u64>);
impl Version {
    pub fn parse(s: &str) -> Result<Self, String> {
        if s.is_empty() {
            return Err("version must not be empty".into());
        }
        let parts: Result<Vec<_>, _> = s
            .split('.')
            .map(|p| {
                p.parse::<u64>()
                    .map_err(|_| format!("invalid numeric version '{s}'"))
            })
            .collect();
        let mut v = parts?;
        while v.len() > 1 && v.last() == Some(&0) {
            v.pop();
        }
        Ok(Self(v))
    }
}
impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let n = self.0.len().max(other.0.len());
        (0..n)
            .map(|i| self.0.get(i).copied().unwrap_or(0))
            .cmp((0..n).map(|i| other.0.get(i).copied().unwrap_or(0)))
    }
}
impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            self.0
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(".")
        )
    }
}

#[derive(Clone, Debug)]
pub struct Specifier {
    op: String,
    version: Version,
}
impl Specifier {
    pub fn parse(s: &str) -> Result<Vec<Self>, String> {
        s.split(',')
            .filter(|x| !x.trim().is_empty())
            .map(|part| {
                let p = part.trim();
                let op = [">=", "<=", "==", "!=", "~=", ">", "<"]
                    .iter()
                    .find(|o| p.starts_with(**o))
                    .ok_or_else(|| format!("unsupported specifier '{p}'"))?;
                let v = Version::parse(p[op.len()..].trim())?;
                if *op == "~=" && v.0.len() < 2 {
                    return Err("compatible release requires at least two components".into());
                }
                Ok(Self {
                    op: (*op).into(),
                    version: v,
                })
            })
            .collect()
    }
    pub fn matches(&self, v: &Version) -> bool {
        match self.op.as_str() {
            ">=" => v >= &self.version,
            "<=" => v <= &self.version,
            ">" => v > &self.version,
            "<" => v < &self.version,
            "==" => v == &self.version,
            "!=" => v != &self.version,
            "~=" => {
                let mut upper = self.version.0.clone();
                let ix = upper.len() - 2;
                upper[ix] += 1;
                upper.truncate(ix + 1);
                let hi = Version(upper);
                v >= &self.version && v < &hi
            }
            _ => false,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Requirement {
    pub name: String,
    #[serde(default)]
    pub specifier: String,
    #[serde(default)]
    pub extras: Vec<String>,
    #[serde(default)]
    pub marker: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    #[serde(default)]
    pub dependencies: Vec<Requirement>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Package {
    pub name: String,
    pub releases: Vec<Release>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub schema_version: u32,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    pub roots: Vec<Requirement>,
    pub packages: Vec<Package>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Locked {
    pub name: String,
    pub version: String,
    pub extras: BTreeSet<String>,
    pub dependencies: Vec<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub schema_version: u32,
    pub packages: Vec<Locked>,
}

fn normalize(s: &str) -> String {
    s.to_ascii_lowercase().replace(['_', '.'], "-")
}
fn marker_ok(
    marker: &Option<String>,
    env: &BTreeMap<String, String>,
    extras: &BTreeSet<String>,
) -> Result<bool, String> {
    let Some(m) = marker else { return Ok(true) };
    // Bounded PEP 508 subset: conjunctions of variable ==/!= string comparisons.
    for term in m.split(" and ") {
        let term = term.trim().trim_matches(|c| c == '(' || c == ')').trim();
        let (var, op, val) = if let Some((a, b)) = term.split_once("==") {
            (a.trim(), "==", b.trim())
        } else if let Some((a, b)) = term.split_once("!=") {
            (a.trim(), "!=", b.trim())
        } else {
            return Err(format!("unsupported marker term '{term}'"));
        };
        let val = val.trim_matches(['\'', '"']);
        let actual = if var == "extra" {
            None
        } else {
            env.get(var).map(String::as_str)
        };
        let ok = if var == "extra" {
            let any = extras.iter().any(|x| x == val);
            if op == "==" {
                any
            } else {
                !any
            }
        } else {
            let actual = actual.ok_or_else(|| format!("unknown marker variable '{var}'"))?;
            if op == "==" {
                actual == val
            } else {
                actual != val
            }
        };
        if !ok {
            return Ok(false);
        }
    }
    Ok(true)
}

type Selected = BTreeMap<String, (Version, String, BTreeSet<String>, Vec<String>)>;

pub fn resolve(input: &Snapshot) -> Result<Plan, String> {
    if input.schema_version != 1 {
        return Err(format!(
            "unsupported schema_version {}",
            input.schema_version
        ));
    }
    let packages: BTreeMap<_, _> = input
        .packages
        .iter()
        .map(|p| (normalize(&p.name), p))
        .collect();
    let mut constraints: BTreeMap<String, Vec<(Requirement, String)>> = BTreeMap::new();
    for r in &input.roots {
        constraints
            .entry(normalize(&r.name))
            .or_default()
            .push((r.clone(), format!("root {}", r.name)));
    }
    let mut chosen: BTreeMap<String, (Version, String, BTreeSet<String>, Vec<String>)> =
        BTreeMap::new();
    fn search(
        packages: &BTreeMap<String, &Package>,
        env: &BTreeMap<String, String>,
        constraints: BTreeMap<String, Vec<(Requirement, String)>>,
        chosen: Selected,
    ) -> Result<Selected, String> {
        let pending = constraints
            .keys()
            .find(|k| !chosen.contains_key(*k))
            .cloned();
        let Some(name) = pending else {
            return Ok(chosen);
        };
        let pkg = packages
            .get(&name)
            .ok_or_else(|| format!("no package '{}' in offline snapshot", name))?;
        let reqs = &constraints[&name];
        let specs: Result<Vec<_>, _> = reqs
            .iter()
            .map(|(r, _)| Specifier::parse(&r.specifier))
            .collect();
        let specs = specs?;
        let mut candidates: Vec<_> = pkg
            .releases
            .iter()
            .filter_map(|r| Version::parse(&r.version).ok().map(|v| (v, r)))
            .filter(|(v, _)| specs.iter().flatten().all(|s| s.matches(v)))
            .collect();
        candidates.sort_by(|a, b| b.0.cmp(&a.0));
        if candidates.is_empty() {
            let chain = reqs
                .iter()
                .map(|(r, src)| format!("{src} requires {}{}", r.name, r.specifier))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(format!("conflict for {name}: no release satisfies {chain}"));
        }
        let mut failures = Vec::new();
        for (version, release) in candidates {
            let mut next = chosen.clone();
            let extras = reqs
                .iter()
                .flat_map(|(r, _)| r.extras.iter().cloned())
                .collect();
            let deps = release
                .dependencies
                .iter()
                .filter_map(|d| match marker_ok(&d.marker, env, &extras) {
                    Ok(true) => Some(Ok(d)),
                    Ok(false) => None,
                    Err(e) => Some(Err(e)),
                })
                .collect::<Result<Vec<_>, _>>()?;
            let depnames = deps.iter().map(|d| normalize(&d.name)).collect::<Vec<_>>();
            next.insert(
                name.clone(),
                (version.clone(), release.version.clone(), extras, depnames),
            );
            let mut cs = constraints.clone();
            for d in deps {
                cs.entry(normalize(&d.name))
                    .or_default()
                    .push((d.clone(), format!("{}=={}", name, release.version)));
            }
            match search(packages, env, cs, next) {
                Ok(x) => return Ok(x),
                Err(e) => failures.push(e),
            }
        }
        Err(failures
            .into_iter()
            .next()
            .unwrap_or_else(|| format!("unsatisfied constraints for {name}")))
    }
    chosen = search(&packages, &input.environment, constraints, chosen)?;
    let mut packages_out = chosen
        .into_iter()
        .map(|(name, (_, version, extras, deps))| Locked {
            name,
            version,
            extras,
            dependencies: deps,
        })
        .collect::<Vec<_>>();
    packages_out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Plan {
        schema_version: 1,
        packages: packages_out,
    })
}
