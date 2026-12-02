use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct Registry {
    pub packages: BTreeMap<String, Vec<PackageVersion>>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct PackageVersion {
    pub version: Version,
    #[serde(default)]
    pub dependencies: Vec<Dependency>,
    #[serde(default)]
    pub platforms: Vec<PlatformPredicate>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct Dependency {
    pub name: String,
    pub requirement: String,
    #[serde(default)]
    pub platform: Option<PlatformPredicate>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq, Ord, PartialOrd)]
pub struct PlatformPredicate {
    #[serde(default)]
    pub os: Option<String>,
    #[serde(default)]
    pub arch: Option<String>,
}

impl PlatformPredicate {
    pub fn matches(&self, platform: &Platform) -> bool {
        self.os.as_ref().is_none_or(|value| value == &platform.os)
            && self
                .arch
                .as_ref()
                .is_none_or(|value| value == &platform.arch)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct Platform {
    pub os: String,
    pub arch: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RootRequirement {
    pub name: String,
    pub requirement: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ResolveRequest {
    pub registry: Registry,
    pub roots: Vec<RootRequirement>,
    pub platform: Platform,
    #[serde(default = "default_search_limit")]
    pub search_limit: usize,
}

fn default_search_limit() -> usize {
    10_000
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct LockedPackage {
    pub name: String,
    pub version: Version,
    pub dependencies: Vec<LockedDependency>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct LockedDependency {
    pub name: String,
    pub version: Version,
    pub requirement: String,
    pub from: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct Lockfile {
    pub format_version: u32,
    pub platform: Platform,
    pub packages: Vec<LockedPackage>,
    pub fingerprint: String,
}

impl Lockfile {
    fn build(platform: Platform, packages: Vec<LockedPackage>) -> Result<Self, ResolveError> {
        #[derive(Serialize)]
        struct Canonical<'a> {
            format_version: u32,
            platform: &'a Platform,
            packages: &'a [LockedPackage],
        }
        let canonical = Canonical {
            format_version: 1,
            platform: &platform,
            packages: &packages,
        };
        let bytes =
            serde_json::to_vec(&canonical).map_err(|error| ResolveError::InvalidMetadata {
                message: error.to_string(),
            })?;
        let fingerprint = format!("sha256:{}", hex(&Sha256::digest(bytes)));
        Ok(Self {
            format_version: 1,
            platform,
            packages,
            fingerprint,
        })
    }

    pub fn canonical_json(&self) -> Result<String, ResolveError> {
        serde_json::to_string_pretty(self).map_err(|error| ResolveError::InvalidMetadata {
            message: error.to_string(),
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct Conflict {
    pub package: String,
    pub constraints: Vec<ConstraintCause>,
    pub available: Vec<Version>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct ConstraintCause {
    pub requirement: String,
    pub from: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResolveError {
    Unsatisfiable {
        conflicts: Vec<Conflict>,
    },
    SearchLimitExceeded {
        limit: usize,
        explored: usize,
        conflicts: Vec<Conflict>,
    },
    InvalidMetadata {
        message: String,
    },
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsatisfiable { conflicts } => write!(
                f,
                "dependency constraints are unsatisfiable ({} conflict(s))",
                conflicts.len()
            ),
            Self::SearchLimitExceeded {
                limit, explored, ..
            } => write!(
                f,
                "search limit {limit} exceeded after {explored} candidate attempts"
            ),
            Self::InvalidMetadata { message } => write!(f, "invalid package metadata: {message}"),
        }
    }
}

impl std::error::Error for ResolveError {}

#[derive(Clone, Debug)]
struct Cause {
    requirement: String,
    from: String,
}

#[derive(Clone, Debug, Default)]
struct State {
    constraints: BTreeMap<String, Vec<Cause>>,
    selected: BTreeMap<String, PackageVersion>,
}

struct Search<'a> {
    registry: &'a Registry,
    platform: &'a Platform,
    limit: usize,
    explored: usize,
    last_conflicts: Vec<Conflict>,
}

pub fn resolve(request: &ResolveRequest) -> Result<Lockfile, ResolveError> {
    let mut state = State::default();
    for root in &request.roots {
        validate_req(&root.requirement)?;
        state
            .constraints
            .entry(root.name.clone())
            .or_default()
            .push(Cause {
                requirement: root.requirement.clone(),
                from: "<root>".into(),
            });
    }
    let mut search = Search {
        registry: &request.registry,
        platform: &request.platform,
        limit: request.search_limit,
        explored: 0,
        last_conflicts: Vec::new(),
    };
    let Some(solution) = search.solve(state)? else {
        return Err(ResolveError::Unsatisfiable {
            conflicts: search.last_conflicts,
        });
    };
    make_lockfile(&solution, &request.platform)
}

impl Search<'_> {
    fn solve(&mut self, mut state: State) -> Result<Option<State>, ResolveError> {
        let invalidated = state.selected.iter().find_map(|(name, selected)| {
            match satisfies_all(&selected.version, &state.constraints[name]) {
                Ok(true) => None,
                Ok(false) => Some(Ok((name.clone(), selected.version.clone()))),
                Err(error) => Some(Err(error)),
            }
        });
        if let Some(invalidated) = invalidated {
            let (name, version) = invalidated?;
            state.selected.remove(&name);
            let source = format!("{name}@{version}");
            state.constraints.retain(|_, causes| {
                causes.retain(|cause| cause.from != source);
                !causes.is_empty()
            });
        }
        let mut pending = state
            .constraints
            .keys()
            .filter(|name| !state.selected.contains_key(*name))
            .cloned()
            .collect::<Vec<_>>();
        pending.sort_by_key(|name| {
            let count = self.candidates(name, &state).len();
            (count, name.clone())
        });
        let Some(name) = pending.first().cloned() else {
            return Ok(Some(state));
        };
        let candidates = self.candidates(&name, &state);
        if candidates.is_empty() {
            self.last_conflicts = vec![self.conflict(&name, &state)];
            return Ok(None);
        }
        let mut found = None;
        for candidate in candidates {
            if self.explored >= self.limit {
                return Err(ResolveError::SearchLimitExceeded {
                    limit: self.limit,
                    explored: self.explored,
                    conflicts: self.last_conflicts.clone(),
                });
            }
            self.explored += 1;
            let mut branch = state.clone();
            branch.selected.insert(name.clone(), candidate.clone());
            let mut deps = candidate
                .dependencies
                .iter()
                .filter(|dependency| {
                    dependency
                        .platform
                        .as_ref()
                        .is_none_or(|p| p.matches(self.platform))
                })
                .collect::<Vec<_>>();
            deps.sort_by(|a, b| (&a.name, &a.requirement).cmp(&(&b.name, &b.requirement)));
            for dependency in deps {
                validate_req(&dependency.requirement)?;
                branch
                    .constraints
                    .entry(dependency.name.clone())
                    .or_default()
                    .push(Cause {
                        requirement: dependency.requirement.clone(),
                        from: format!("{}@{}", name, candidate.version),
                    });
            }
            if let Some(solution) = self.solve(branch)? {
                found = Some(solution);
                break;
            }
        }
        Ok(found)
    }

    fn candidates(&self, name: &str, state: &State) -> Vec<PackageVersion> {
        let mut versions = self
            .registry
            .packages
            .get(name)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|package| package.platforms.iter().all(|p| p.matches(self.platform)))
            .filter(|package| {
                satisfies_all(&package.version, &state.constraints[name]).unwrap_or(false)
            })
            .collect::<Vec<_>>();
        versions.sort_by(|a, b| b.version.cmp(&a.version));
        versions
    }

    fn conflict(&self, name: &str, state: &State) -> Conflict {
        let mut constraints = state
            .constraints
            .get(name)
            .into_iter()
            .flatten()
            .map(|cause| ConstraintCause {
                requirement: cause.requirement.clone(),
                from: cause.from.clone(),
            })
            .collect::<Vec<_>>();
        constraints.sort_by(|a, b| (&a.from, &a.requirement).cmp(&(&b.from, &b.requirement)));
        constraints.dedup();
        Conflict {
            package: name.into(),
            constraints,
            available: self
                .registry
                .packages
                .get(name)
                .into_iter()
                .flatten()
                .map(|package| package.version.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
        }
    }
}

fn make_lockfile(state: &State, platform: &Platform) -> Result<Lockfile, ResolveError> {
    let mut packages = Vec::new();
    for (name, package) in &state.selected {
        let mut dependencies = Vec::new();
        for dependency in &package.dependencies {
            if dependency
                .platform
                .as_ref()
                .is_some_and(|p| !p.matches(platform))
            {
                continue;
            }
            if let Some(selected) = state.selected.get(&dependency.name) {
                dependencies.push(LockedDependency {
                    name: dependency.name.clone(),
                    version: selected.version.clone(),
                    requirement: dependency.requirement.clone(),
                    from: format!("{name}@{}", package.version),
                });
            }
        }
        dependencies.sort_by(|a, b| {
            (&a.name, &a.requirement, &a.from).cmp(&(&b.name, &b.requirement, &b.from))
        });
        packages.push(LockedPackage {
            name: name.clone(),
            version: package.version.clone(),
            dependencies,
        });
    }
    Lockfile::build(platform.clone(), packages)
}

fn validate_req(requirement: &str) -> Result<VersionReq, ResolveError> {
    VersionReq::parse(requirement).map_err(|error| ResolveError::InvalidMetadata {
        message: format!("invalid version requirement {requirement:?}: {error}"),
    })
}

fn satisfies_all(version: &Version, causes: &[Cause]) -> Result<bool, ResolveError> {
    causes
        .iter()
        .map(|cause| {
            validate_req(&cause.requirement).map(|requirement| requirement.matches(version))
        })
        .try_fold(true, |matches, next| next.map(|next| matches && next))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn compare_fingerprints(left: &Lockfile, right: &Lockfile) -> bool {
    left.fingerprint == right.fingerprint
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(value: &str) -> Version {
        Version::parse(value).unwrap()
    }
    fn package(value: &str, dependencies: Vec<Dependency>) -> PackageVersion {
        PackageVersion {
            version: version(value),
            dependencies,
            platforms: vec![],
        }
    }
    fn dep(name: &str, requirement: &str) -> Dependency {
        Dependency {
            name: name.into(),
            requirement: requirement.into(),
            platform: None,
        }
    }
    fn request(
        packages: Vec<(&str, Vec<PackageVersion>)>,
        roots: Vec<RootRequirement>,
    ) -> ResolveRequest {
        ResolveRequest {
            registry: Registry {
                packages: packages
                    .into_iter()
                    .map(|(name, versions)| (name.into(), versions))
                    .collect(),
            },
            roots,
            platform: Platform {
                os: "linux".into(),
                arch: "x86_64".into(),
            },
            search_limit: 1000,
        }
    }

    #[test]
    fn backtracks_for_transitive_constraints_and_emits_stable_lock() {
        let req = request(
            vec![
                (
                    "app",
                    vec![package(
                        "1.0.0",
                        vec![dep("alpha", "^1"), dep("beta", "^1")],
                    )],
                ),
                (
                    "alpha",
                    vec![
                        package("1.0.0", vec![dep("shared", "^1")]),
                        package("2.0.0", vec![dep("shared", "^2")]),
                    ],
                ),
                ("beta", vec![package("1.0.0", vec![dep("shared", "^1")])]),
                (
                    "shared",
                    vec![package("1.0.0", vec![]), package("2.0.0", vec![])],
                ),
            ],
            vec![RootRequirement {
                name: "app".into(),
                requirement: "*".into(),
            }],
        );
        let first = resolve(&req).unwrap();
        let second = resolve(&req).unwrap();
        assert!(compare_fingerprints(&first, &second));
        assert_eq!(
            first
                .packages
                .iter()
                .find(|p| p.name == "shared")
                .unwrap()
                .version,
            version("1.0.0")
        );
    }

    #[test]
    fn filters_platform_dependencies_and_reports_conflicting_causes() {
        let platform_only = Dependency {
            name: "unix".into(),
            requirement: "^1".into(),
            platform: Some(PlatformPredicate {
                os: Some("linux".into()),
                arch: None,
            }),
        };
        let req = request(
            vec![
                ("app", vec![package("1.0.0", vec![platform_only])]),
                ("unix", vec![package("1.0.0", vec![])]),
            ],
            vec![RootRequirement {
                name: "app".into(),
                requirement: "*".into(),
            }],
        );
        let lock = resolve(&req).unwrap();
        assert_eq!(lock.packages.len(), 2);

        let impossible = request(
            vec![(
                "x",
                vec![package("1.0.0", vec![]), package("2.0.0", vec![])],
            )],
            vec![
                RootRequirement {
                    name: "x".into(),
                    requirement: "^1".into(),
                },
                RootRequirement {
                    name: "x".into(),
                    requirement: "^2".into(),
                },
            ],
        );
        match resolve(&impossible).unwrap_err() {
            ResolveError::Unsatisfiable { conflicts } => {
                assert_eq!(conflicts[0].constraints.len(), 2)
            }
            other => panic!("unexpected error {other:?}"),
        }
    }

    #[test]
    fn reports_search_limit_exhaustion() {
        let mut req = request(
            vec![("x", vec![package("1.0.0", vec![])])],
            vec![RootRequirement {
                name: "x".into(),
                requirement: "*".into(),
            }],
        );
        req.search_limit = 0;
        assert!(matches!(
            resolve(&req),
            Err(ResolveError::SearchLimitExceeded { .. })
        ));
    }

    #[test]
    fn removes_dependencies_from_invalidated_candidate_before_reselection() {
        let req = request(
            vec![
                ("root", vec![package("1.0.0", vec![dep("pick", "*")])]),
                (
                    "pick",
                    vec![
                        package("2.0.0", vec![dep("stale", "^2")]),
                        package("1.0.0", vec![dep("stale", "^1")]),
                    ],
                ),
                ("late", vec![package("1.0.0", vec![dep("pick", "^1")])]),
                (
                    "stale",
                    vec![package("1.0.0", vec![]), package("2.0.0", vec![])],
                ),
            ],
            vec![
                RootRequirement {
                    name: "root".into(),
                    requirement: "*".into(),
                },
                RootRequirement {
                    name: "late".into(),
                    requirement: "*".into(),
                },
            ],
        );
        let lock = resolve(&req).unwrap();
        assert_eq!(
            lock.packages
                .iter()
                .find(|p| p.name == "pick")
                .unwrap()
                .version,
            version("1.0.0")
        );
        assert!(!lock
            .packages
            .iter()
            .any(|p| p.name == "stale" && p.version == version("2.0.0")));
    }
}
