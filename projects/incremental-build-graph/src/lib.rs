use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub const MAX_TARGETS: usize = 10_000;
pub const MAX_INPUTS_PER_TARGET: usize = 1_000;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TargetId(String);

impl TargetId {
    /// Parses and validates a slash-separated target identifier.
    ///
    /// # Errors
    /// Returns an error when the identifier has invalid characters or segments.
    pub fn parse(value: impl Into<String>) -> Result<Self, GraphError> {
        let value = value.into();
        let valid = !value.is_empty()
            && value.len() <= 128
            && value.split('/').all(|part| {
                !part.is_empty()
                    && part != "."
                    && part != ".."
                    && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
            });
        if valid { Ok(Self(value)) } else { Err(GraphError::InvalidTarget(value)) }
    }
    #[must_use]
    pub fn as_str(&self) -> &str { &self.0 }
}
impl fmt::Display for TargetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TargetSpec {
    pub id: TargetId,
    #[serde(default)]
    pub dependencies: Vec<TargetId>,
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    #[serde(default)]
    pub action: String,
    #[serde(default = "default_duration")]
    pub duration_ms: u64,
}
fn default_duration() -> u64 { 1 }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest { pub targets: Vec<TargetSpec> }

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum GraphError {
    InvalidTarget(String), DuplicateTarget(String), UnknownDependency { target: String, dependency: String },
    Cycle(Vec<String>), TooManyTargets(usize), TooManyInputs { target: String, count: usize },
}
impl fmt::Display for GraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTarget(id) => write!(f, "invalid target identifier '{id}' (use 1-128 ASCII alphanumeric, '.', '_', '-' segments separated by '/')"),
            Self::DuplicateTarget(id) => write!(f, "duplicate target '{id}'"),
            Self::UnknownDependency { target, dependency } => write!(f, "target '{target}' depends on unknown target '{dependency}'"),
            Self::Cycle(nodes) => write!(f, "dependency cycle detected: {}", nodes.join(" -> ")),
            Self::TooManyTargets(count) => write!(f, "manifest has {count} targets, maximum is {MAX_TARGETS}"),
            Self::TooManyInputs { target, count } => write!(f, "target '{target}' has {count} inputs, maximum is {MAX_INPUTS_PER_TARGET}"),
        }
    }
}
impl std::error::Error for GraphError {}

#[derive(Clone, Debug)]
pub struct BuildGraph { targets: BTreeMap<TargetId, TargetSpec>, order: Vec<TargetId> }

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Cache { pub signatures: BTreeMap<TargetId, String> }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub rebuild: Vec<TargetId>, pub cache_hits: Vec<TargetId>,
    pub signatures: BTreeMap<TargetId, String>,
    pub invalidation_witnesses: BTreeMap<TargetId, String>,
    pub critical_path_ms: u64, pub critical_path: Vec<TargetId>,
}

impl BuildGraph {
    /// Builds a graph and validates all dependency references and cycles.
    ///
    /// # Errors
    /// Returns an error for invalid identifiers, duplicate targets, unknown dependencies,
    /// resource-limit violations, or dependency cycles.
    pub fn new(specs: Vec<TargetSpec>) -> Result<Self, GraphError> {
        if specs.len() > MAX_TARGETS { return Err(GraphError::TooManyTargets(specs.len())); }
        let mut targets = BTreeMap::new();
        for spec in specs {
            TargetId::parse(spec.id.0.clone())?;
            if spec.inputs.len() > MAX_INPUTS_PER_TARGET { return Err(GraphError::TooManyInputs { target: spec.id.to_string(), count: spec.inputs.len() }); }
            let key = spec.id.clone();
            if targets.insert(key.clone(), spec).is_some() { return Err(GraphError::DuplicateTarget(key.to_string())); }
        }
        let mut dependents: BTreeMap<TargetId, Vec<TargetId>> = targets.keys().cloned().map(|id| (id, Vec::new())).collect();
        let mut indegree = BTreeMap::new();
        for (id, spec) in &targets {
            let unique: BTreeSet<_> = spec.dependencies.iter().collect();
            if unique.len() != spec.dependencies.len() { return Err(GraphError::DuplicateTarget(format!("duplicate dependency on '{id}'"))); }
            indegree.insert(id.clone(), spec.dependencies.len());
            for dependency in &spec.dependencies {
                if !targets.contains_key(dependency) { return Err(GraphError::UnknownDependency { target: id.to_string(), dependency: dependency.to_string() }); }
                if let Some(children) = dependents.get_mut(dependency) { children.push(id.clone()); }
            }
        }
        for children in dependents.values_mut() { children.sort(); }
        let mut ready: BTreeSet<_> = indegree.iter().filter(|(_, n)| **n == 0).map(|(id, _)| id.clone()).collect();
        let mut order = Vec::with_capacity(targets.len());
        while let Some(id) = ready.pop_first() {
            order.push(id.clone());
            for child in &dependents[&id] {
                if let Some(degree) = indegree.get_mut(child) {
                    *degree -= 1;
                    if *degree == 0 { ready.insert(child.clone()); }
                }
            }
        }
        if order.len() != targets.len() {
            let remaining: Vec<_> = indegree.iter().filter(|(_, n)| **n > 0).map(|(id, _)| id.to_string()).collect();
            return Err(GraphError::Cycle(remaining));
        }
        Ok(Self { targets, order })
    }

    /// Constructs a graph from a deserialized manifest.
    ///
    /// # Errors
    /// Returns the validation error produced while constructing the graph.
    pub fn from_manifest(manifest: Manifest) -> Result<Self, GraphError> { Self::new(manifest.targets) }

    #[must_use]
    pub fn plan(&self, cache: &Cache) -> Plan {
        let mut signatures: BTreeMap<TargetId, String> = BTreeMap::new();
        let mut rebuild = Vec::new();
        let mut hits = Vec::new();
        let mut witnesses = BTreeMap::new();
        let mut critical_lengths: BTreeMap<TargetId, u64> = BTreeMap::new();
        let mut critical_predecessor: BTreeMap<TargetId, Option<TargetId>> = BTreeMap::new();
        for id in &self.order {
            let spec = &self.targets[id];
            let mut hasher = Sha256::new();
            feed(&mut hasher, b"incremental-build-graph-v1");
            feed(&mut hasher, spec.action.as_bytes());
            for (name, value) in &spec.inputs { feed(&mut hasher, name.as_bytes()); feed(&mut hasher, value.as_bytes()); }
            for dependency in &spec.dependencies { feed(&mut hasher, dependency.as_str().as_bytes()); feed(&mut hasher, signatures[dependency].as_bytes()); }
            let signature = format!("{:x}", hasher.finalize());
            let witness = if cache.signatures.get(id) == Some(&signature) { hits.push(id.clone()); None } else {
                rebuild.push(id.clone());
                Some(spec.dependencies.iter().find(|dep| witnesses.contains_key(*dep)).map_or_else(|| id.to_string(), |dep| format!("{} -> {id}", witnesses[dep])))
            };
            if let Some(witness) = witness { witnesses.insert(id.clone(), witness); }
            signatures.insert(id.clone(), signature);
            let parent = spec.dependencies.iter().filter_map(|dep| critical_lengths.get(dep).map(|length| (dep, *length))).max_by_key(|(dep, length)| (*length, (*dep).clone()));
            let prior = parent.map_or(0, |(_, length)| length);
            critical_lengths.insert(id.clone(), prior.saturating_add(spec.duration_ms));
            critical_predecessor.insert(id.clone(), parent.map(|(dep, _)| dep.clone()));
        }
        let end = critical_lengths.iter().max_by_key(|(id, length)| (**length, (*id).clone()));
        let (critical_path_ms, mut cursor) = end.map_or((0, None), |(id, length)| (*length, Some(id.clone())));
        let mut critical_path = Vec::new();
        while let Some(ref id) = cursor { critical_path.push(id.clone()); cursor.clone_from(&critical_predecessor[id]); }
        critical_path.reverse();
        Plan { rebuild, cache_hits: hits, signatures, invalidation_witnesses: witnesses, critical_path_ms, critical_path }
    }

    pub fn update(&self, cache: &mut Cache) -> Plan {
        let plan = self.plan(cache);
        cache.signatures = plan.signatures.clone();
        plan
    }
}

fn feed(hasher: &mut Sha256, bytes: &[u8]) { hasher.update((bytes.len() as u64).to_be_bytes()); hasher.update(bytes); }

#[cfg(test)]
mod tests {
    use super::*;
    fn id(s: &str) -> TargetId { TargetId::parse(s).unwrap() }
    fn target(name: &str, deps: &[&str], value: &str) -> TargetSpec {
        TargetSpec { id: id(name), dependencies: deps.iter().map(|dep| id(dep)).collect(), inputs: BTreeMap::from([("source".into(), value.into())]), action: "compile".into(), duration_ms: 10 }
    }
    #[test]
    fn leaf_change_rebuilds_only_its_reachable_dependents() {
        let graph = BuildGraph::new(vec![target("lib", &[], "a"), target("app", &["lib"], "same"), target("docs", &[], "same")]).unwrap();
        let mut cache = Cache::default();
        assert_eq!(graph.update(&mut cache).rebuild.len(), 3);
        let graph = BuildGraph::new(vec![target("lib", &[], "b"), target("app", &["lib"], "same"), target("docs", &[], "same")]).unwrap();
        let plan = graph.plan(&cache);
        assert_eq!(plan.rebuild, vec![id("lib"), id("app")]);
        assert_eq!(plan.cache_hits, vec![id("docs")]);
        assert!(plan.invalidation_witnesses[&id("app")].contains("lib"));
    }
    #[test]
    fn cycle_has_target_diagnostic_and_ids_are_validated() {
        let err = BuildGraph::new(vec![target("a", &["b"], ""), target("b", &["a"], "")]).unwrap_err();
        assert!(err.to_string().contains("cycle detected"));
        assert!(TargetId::parse("../escape").is_err());
    }
}
