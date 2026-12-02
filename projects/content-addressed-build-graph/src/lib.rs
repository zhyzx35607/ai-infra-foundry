use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub snapshot: BTreeMap<String, String>,
    #[serde(default)]
    pub previous: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Task {
    pub id: String,
    pub command: String,
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Evaluation {
    pub tasks: Vec<TaskResult>,
    pub rebuild: Vec<RebuildReason>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct TaskResult {
    pub id: String,
    pub key: String,
    pub status: Status,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Reuse,
    Rebuild,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RebuildReason {
    pub task: String,
    pub causes: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(String),
    Cycle(Vec<String>),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) => f.write_str(s),
            Self::Cycle(p) => write!(f, "dependency cycle: {}", p.join(" -> ")),
        }
    }
}
impl std::error::Error for Error {}

pub fn evaluate(manifest: &Manifest) -> Result<Evaluation, Error> {
    let mut tasks = BTreeMap::new();
    for task in &manifest.tasks {
        if task.id.is_empty() || tasks.insert(task.id.as_str(), task).is_some() {
            return Err(Error::Invalid(format!(
                "empty or duplicate task id: {}",
                task.id
            )));
        }
    }
    let mut indegree: BTreeMap<&str, usize> = tasks.keys().map(|id| (*id, 0)).collect();
    let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for task in &manifest.tasks {
        let mut seen = BTreeSet::new();
        for dep in &task.dependencies {
            if !tasks.contains_key(dep.as_str()) {
                return Err(Error::Invalid(format!(
                    "task {} depends on missing task {dep}",
                    task.id
                )));
            }
            if dep == &task.id || !seen.insert(dep.as_str()) {
                return Err(Error::Invalid(format!(
                    "self or duplicate dependency for task {}: {dep}",
                    task.id
                )));
            }
            dependents.entry(dep).or_default().push(task.id.as_str());
            *indegree.get_mut(task.id.as_str()).expect("validated task") += 1;
        }
        let mut seen_inputs = BTreeSet::new();
        for input in &task.inputs {
            if input.is_empty() || !seen_inputs.insert(input) {
                return Err(Error::Invalid(format!(
                    "empty or duplicate input for task {}: {input}",
                    task.id
                )));
            }
            if !manifest.snapshot.contains_key(input) {
                return Err(Error::Invalid(format!(
                    "snapshot is missing declared input {input} for task {}",
                    task.id
                )));
            }
        }
    }
    for values in dependents.values_mut() {
        values.sort_unstable();
    }
    let mut ready: BTreeSet<&str> = indegree
        .iter()
        .filter_map(|(id, n)| (*n == 0).then_some(*id))
        .collect();
    let mut order = Vec::with_capacity(tasks.len());
    while let Some(id) = ready.pop_first() {
        order.push(id);
        if let Some(next) = dependents.get(id) {
            for child in next {
                let n = indegree.get_mut(child).expect("validated task");
                *n -= 1;
                if *n == 0 {
                    ready.insert(child);
                }
            }
        }
    }
    if order.len() != tasks.len() {
        return Err(Error::Cycle(find_cycle(&tasks, &dependents, &indegree)));
    }

    let mut keys: BTreeMap<&str, String> = BTreeMap::new();
    let mut causes: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for id in &order {
        let task = tasks[id];
        let mut h = Sha256::new();
        feed(&mut h, b"content-addressed-build-graph-v1");
        feed(&mut h, task.command.as_bytes());
        let mut inputs = task.inputs.clone();
        inputs.sort();
        for input in inputs {
            feed(&mut h, input.as_bytes());
            feed(&mut h, manifest.snapshot[&input].as_bytes());
        }
        let mut deps = task.dependencies.clone();
        deps.sort();
        for dep in deps {
            feed(&mut h, dep.as_bytes());
            feed(&mut h, keys[dep.as_str()].as_bytes());
        }
        let key = format!("sha256:{}", hex(&h.finalize()));
        let own_changed = manifest.previous.get(*id).is_none_or(|old| old != &key);
        let mut found = BTreeSet::new();
        if own_changed {
            found.insert(if manifest.previous.contains_key(*id) {
                format!("key_changed:{id}")
            } else {
                format!("no_previous_key:{id}")
            });
        }
        for dep in &task.dependencies {
            if let Some(dep_causes) = causes.get(dep.as_str()) {
                found.extend(dep_causes.iter().cloned());
            }
        }
        causes.insert(id, found);
        keys.insert(id, key);
    }
    let task_results = order
        .iter()
        .map(|id| TaskResult {
            id: (*id).into(),
            key: keys[id].clone(),
            status: if causes[id].is_empty() {
                Status::Reuse
            } else {
                Status::Rebuild
            },
        })
        .collect();
    let rebuild = order
        .iter()
        .filter(|id| !causes[*id].is_empty())
        .map(|id| RebuildReason {
            task: (*id).into(),
            causes: causes[id].iter().cloned().collect(),
        })
        .collect();
    Ok(Evaluation {
        tasks: task_results,
        rebuild,
    })
}

fn feed(h: &mut Sha256, bytes: &[u8]) {
    h.update((bytes.len() as u64).to_be_bytes());
    h.update(bytes);
}
fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 15) as usize] as char);
    }
    out
}
fn find_cycle<'a>(
    tasks: &BTreeMap<&'a str, &Task>,
    dependents: &BTreeMap<&'a str, Vec<&'a str>>,
    remaining: &BTreeMap<&'a str, usize>,
) -> Vec<String> {
    fn visit<'a>(
        id: &'a str,
        deps: &BTreeMap<&'a str, Vec<&'a str>>,
        rem: &BTreeMap<&'a str, usize>,
        state: &mut BTreeMap<&'a str, u8>,
        stack: &mut Vec<&'a str>,
    ) -> Option<Vec<String>> {
        state.insert(id, 1);
        stack.push(id);
        if let Some(nexts) = deps.get(id) {
            for next in nexts {
                if rem.get(next).copied().unwrap_or(0) == 0 {
                    continue;
                }
                match state.get(next).copied().unwrap_or(0) {
                    0 => {
                        if let Some(p) = visit(next, deps, rem, state, stack) {
                            return Some(p);
                        }
                    }
                    1 => {
                        let start = stack.iter().position(|x| x == next).unwrap_or(0);
                        let mut p: Vec<String> =
                            stack[start..].iter().map(|x| (*x).into()).collect();
                        p.push((*next).into());
                        return Some(p);
                    }
                    _ => (),
                }
            }
        }
        stack.pop();
        state.insert(id, 2);
        None
    }
    let mut state = BTreeMap::new();
    let mut stack = Vec::new();
    for id in tasks.keys() {
        if remaining.get(id).copied().unwrap_or(0) > 0 && state.get(id).copied().unwrap_or(0) == 0 {
            if let Some(p) = visit(id, dependents, remaining, &mut state, &mut stack) {
                return p;
            }
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn manifest(snapshot: &str, command: &str, previous: BTreeMap<String, String>) -> Manifest {
        Manifest {
            tasks: vec![
                Task {
                    id: "compile".into(),
                    command: command.into(),
                    inputs: vec!["src".into()],
                    dependencies: vec![],
                },
                Task {
                    id: "package".into(),
                    command: "pack".into(),
                    inputs: vec![],
                    dependencies: vec!["compile".into()],
                },
            ],
            snapshot: BTreeMap::from([("src".into(), snapshot.into())]),
            previous,
        }
    }
    fn baseline() -> BTreeMap<String, String> {
        evaluate(&manifest("one", "compiler", BTreeMap::new()))
            .unwrap()
            .tasks
            .into_iter()
            .map(|t| (t.id, t.key))
            .collect()
    }
    #[test]
    fn reuses_stable_keys_and_propagates_input_and_command_changes() {
        let old = baseline();
        let noop = evaluate(&manifest("one", "compiler", old.clone())).unwrap();
        assert!(noop.rebuild.is_empty());
        let changed = evaluate(&manifest("two", "compiler", old.clone())).unwrap();
        assert_eq!(
            changed
                .rebuild
                .iter()
                .map(|r| r.task.as_str())
                .collect::<Vec<_>>(),
            ["compile", "package"]
        );
        assert!(changed
            .rebuild
            .iter()
            .all(|r| r.causes.contains(&"key_changed:compile".into())));
        let command = evaluate(&manifest("one", "compiler --fast", old)).unwrap();
        assert_eq!(
            command
                .rebuild
                .iter()
                .map(|r| r.task.as_str())
                .collect::<Vec<_>>(),
            ["compile", "package"]
        );
    }
    #[test]
    fn reports_deterministic_cycle_path_and_json() {
        let m = Manifest {
            tasks: vec![
                Task {
                    id: "a".into(),
                    command: "a".into(),
                    inputs: vec![],
                    dependencies: vec!["b".into()],
                },
                Task {
                    id: "b".into(),
                    command: "b".into(),
                    inputs: vec![],
                    dependencies: vec!["a".into()],
                },
            ],
            snapshot: BTreeMap::new(),
            previous: BTreeMap::new(),
        };
        assert_eq!(
            evaluate(&m).unwrap_err(),
            Error::Cycle(vec!["a".into(), "b".into(), "a".into()])
        );
        let output = evaluate(&manifest("one", "compiler", baseline())).unwrap();
        assert_eq!(
            serde_json::to_vec(&output).unwrap(),
            serde_json::to_vec(&evaluate(&manifest("one", "compiler", baseline())).unwrap())
                .unwrap()
        );
    }
}
