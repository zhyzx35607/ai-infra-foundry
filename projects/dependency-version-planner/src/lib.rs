pub mod version;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use version::{Constraint, Version};

#[derive(Clone, Debug, Deserialize)]
pub struct Registry {
    pub packages: BTreeMap<String, Vec<PackageVersion>>,
}
#[derive(Clone, Debug, Deserialize)]
pub struct PackageVersion {
    pub version: String,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Request {
    pub registry: Registry,
    pub roots: BTreeMap<String, String>,
    #[serde(default = "default_limit")]
    pub search_limit: usize,
}
fn default_limit() -> usize {
    10_000
}
#[derive(Clone, Debug, Serialize)]
pub struct Solution {
    pub status: String,
    pub selected: BTreeMap<String, String>,
    pub explanations: BTreeMap<String, Vec<ConstraintSource>>,
    pub explored: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict: Option<Conflict>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Conflict {
    pub package: String,
    pub constraints: Vec<ConstraintSource>,
    pub available: Vec<String>,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct ConstraintSource {
    pub range: String,
    pub path: Vec<String>,
}
#[derive(Clone, Debug)]
struct State {
    constraints: BTreeMap<String, Vec<ConstraintSource>>,
    selected: BTreeMap<String, (Version, PackageVersion)>,
}

pub fn solve(request: &Request) -> Solution {
    let mut state = State {
        constraints: BTreeMap::new(),
        selected: BTreeMap::new(),
    };
    for (p, r) in &request.roots {
        state
            .constraints
            .entry(p.clone())
            .or_default()
            .push(ConstraintSource {
                range: r.clone(),
                path: vec![p.clone()],
            });
    }
    let mut explored = 0;
    match search(request, state, &mut explored) {
        Ok(s) => Solution {
            status: "solved".into(),
            selected: s
                .selected
                .iter()
                .map(|(p, (v, _))| (p.clone(), v.to_string()))
                .collect(),
            explanations: s.constraints,
            explored,
            conflict: None,
        },
        Err(mut c) => {
            c.reason = if explored >= request.search_limit {
                "search_limit".into()
            } else {
                "no compatible version satisfies all constraints".into()
            };
            Solution {
                status: if explored >= request.search_limit {
                    "limit_reached"
                } else {
                    "unsatisfiable"
                }
                .into(),
                selected: BTreeMap::new(),
                explanations: BTreeMap::new(),
                explored,
                conflict: Some(c),
            }
        }
    }
}

fn search(req: &Request, s: State, explored: &mut usize) -> Result<State, Conflict> {
    if *explored >= req.search_limit {
        return Err(Conflict {
            package: "".into(),
            constraints: vec![],
            available: vec![],
            reason: "search limit reached".into(),
        });
    }
    let unresolved = s
        .constraints
        .keys()
        .find(|p| !s.selected.contains_key(*p))
        .cloned();
    let Some(package) = unresolved else {
        return Ok(s);
    };
    let sources = s.constraints[&package].clone();
    let constraints: Result<Vec<_>, _> = sources
        .iter()
        .map(|x| x.range.parse::<Constraint>().map_err(|_| ()))
        .collect();
    let constraints = constraints.map_err(|_| Conflict {
        package: package.clone(),
        constraints: sources.clone(),
        available: vec![],
        reason: "invalid constraint".into(),
    })?;
    let mut candidates: Vec<(Version, PackageVersion)> = req
        .registry
        .packages
        .get(&package)
        .into_iter()
        .flatten()
        .filter_map(|pv| pv.version.parse::<Version>().ok().map(|v| (v, pv.clone())))
        .filter(|(v, _)| constraints.iter().all(|c| c.matches(v)))
        .collect();
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    if candidates.is_empty() {
        let available = req
            .registry
            .packages
            .get(&package)
            .into_iter()
            .flatten()
            .map(|p| p.version.clone())
            .collect();
        return Err(Conflict {
            package,
            constraints: sources,
            available,
            reason: String::new(),
        });
    }
    let mut last = None;
    for (version, pv) in candidates {
        *explored += 1;
        if *explored > req.search_limit {
            break;
        }
        let mut branch = s.clone();
        branch
            .selected
            .insert(package.clone(), (version, pv.clone()));
        let mut invalid = false;
        for (dep, range) in &pv.dependencies {
            let mut path = sources
                .first()
                .map(|x| x.path.clone())
                .unwrap_or_else(|| vec![package.clone()]);
            path.push(format!("{package}@{}", pv.version));
            path.push(dep.clone());
            branch
                .constraints
                .entry(dep.clone())
                .or_default()
                .push(ConstraintSource {
                    range: range.clone(),
                    path,
                });
            if let Some((chosen, _)) = branch.selected.get(dep) {
                if range
                    .parse::<Constraint>()
                    .is_ok_and(|c| !c.matches(chosen))
                {
                    last = Some(Conflict {
                        package: dep.clone(),
                        constraints: branch.constraints[dep].clone(),
                        available: req
                            .registry
                            .packages
                            .get(dep)
                            .into_iter()
                            .flatten()
                            .map(|item| item.version.clone())
                            .collect(),
                        reason: String::new(),
                    });
                    invalid = true;
                    break;
                }
            }
        }
        if !invalid {
            match search(req, branch, explored) {
                Ok(done) => return Ok(done),
                Err(c) => last = Some(c),
            }
        }
    }
    Err(last.unwrap_or_else(|| Conflict {
        package: package.clone(),
        constraints: sources,
        available: vec![],
        reason: String::new(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(json: &str) -> Solution {
        solve(&serde_json::from_str(json).unwrap())
    }
    #[test]
    fn solves_transitive_and_backtracks_diamond() {
        let a = run(
            r#"{"registry":{"packages":{"a":[{"version":"1.0.0","dependencies":{"b":">=1.0.0","c":">=1.0.0"}}],"b":[{"version":"2.0.0","dependencies":{"x":"=2.0.0"}},{"version":"1.0.0","dependencies":{"x":"=1.0.0"}}],"c":[{"version":"1.0.0","dependencies":{"x":"=1.0.0"}}],"x":[{"version":"2.0.0"},{"version":"1.0.0"}]}},"roots":{"a":"*"}}"#,
        );
        assert_eq!(a.status, "solved");
        assert_eq!(a.selected["x"], "1.0.0");
    }
    #[test]
    fn reports_unsat_paths_and_bounded_search() {
        let a =
            run(r#"{"registry":{"packages":{"x":[{"version":"1.0.0"}]}},"roots":{"x":">2.0.0"}}"#);
        assert_eq!(a.status, "unsatisfiable");
        assert!(!a.conflict.unwrap().constraints.is_empty());
        let b = run(
            r#"{"registry":{"packages":{"x":[{"version":"1.0.0"}]}},"roots":{"x":"*"},"search_limit":0}"#,
        );
        assert_eq!(b.status, "limit_reached");
    }
}
