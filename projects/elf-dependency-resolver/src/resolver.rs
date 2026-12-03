use crate::elf::{parse_elf, ElfMetadata};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::error::Error;
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_OBJECTS: usize = 20_000;

#[derive(Debug, Clone, Default)]
pub struct ResolverConfig {
    /// Directories corresponding to the loader's environment search path.
    pub env_paths: Vec<PathBuf>,
    /// Directories searched after object-specific paths.
    pub system_roots: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub root: String,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub path: String,
    pub class: u8,
    pub machine: u16,
    pub soname: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Edge {
    pub from: String,
    pub needed: String,
    pub status: EdgeStatus,
    /// The first candidate according to loader search order, if any.
    pub resolved: Option<String>,
    /// Search location that supplied `resolved`, when a candidate was found.
    pub selected_from: Option<SearchLocation>,
    /// All distinct matching files in search order, including the selected file.
    pub candidates: Vec<String>,
    /// Search directories tested in order. This makes resolution provenance auditable.
    pub searched: Vec<SearchLocation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EdgeStatus {
    Resolved,
    Missing,
    Ambiguous,
}

#[derive(Debug, Clone)]
pub struct SearchLocation {
    pub source: String,
    pub path: String,
}

#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub path: Option<String>,
}

#[derive(Debug)]
pub struct ResolveError(String);

impl fmt::Display for ResolveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Error for ResolveError {}

impl From<std::io::Error> for ResolveError {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SearchDir {
    source: String,
    path: PathBuf,
}

#[derive(Debug)]
struct Object {
    metadata: ElfMetadata,
}

/// Resolves an ELF root and its transitive `DT_NEEDED` graph without executing any object.
pub fn analyze(root: &Path, config: &ResolverConfig) -> Result<Report, ResolveError> {
    let root = fs::canonicalize(root).map_err(|error| {
        ResolveError(format!(
            "cannot canonicalize root {}: {error}",
            root.display()
        ))
    })?;
    let mut objects = BTreeMap::<PathBuf, Object>::new();
    let root_object = read_object(&root)?;
    objects.insert(root.clone(), root_object);

    let mut edges = Vec::new();
    let mut diagnostics = Vec::new();
    let mut queue = VecDeque::from([(root.clone(), Vec::<SearchDir>::new())]);
    let mut processed = BTreeSet::<PathBuf>::new();

    while let Some((requester, inherited_rpath)) = queue.pop_front() {
        if !processed.insert(requester.clone()) {
            continue;
        }
        let metadata = objects
            .get(&requester)
            .map(|object| object.metadata.clone())
            .ok_or_else(|| {
                ResolveError(format!("internal graph error for {}", requester.display()))
            })?;
        let origin = requester.parent().unwrap_or_else(|| Path::new("/"));
        let has_runpath = metadata.runpath.is_some();
        let local_rpath = if has_runpath {
            Vec::new()
        } else {
            metadata
                .rpath
                .as_deref()
                .map(|paths| expand_path_list(paths, origin, "rpath"))
                .unwrap_or_default()
        };
        let local_runpath = metadata
            .runpath
            .as_deref()
            .map(|paths| expand_path_list(paths, origin, "runpath"))
            .unwrap_or_default();

        for needed in &metadata.needed {
            // A slash in DT_NEEDED denotes a path rather than a library name.
            let locations = if needed.contains('/') {
                vec![SearchDir {
                    source: "needed_path".to_owned(),
                    path: expand_tokens(Path::new(needed), origin),
                }]
            } else {
                let mut search = Vec::new();
                // Ancestor RPATH entries remain inherited even when this object has a
                // RUNPATH; only this object's own legacy RPATH is suppressed by RUNPATH.
                search.extend(inherited_rpath.iter().cloned());
                if !has_runpath {
                    search.extend(local_rpath.iter().cloned());
                }
                search.extend(config.env_paths.iter().map(|path| SearchDir {
                    source: "environment".to_owned(),
                    path: expand_tokens(path, origin),
                }));
                search.extend(local_runpath.iter().cloned());
                search.extend(config.system_roots.iter().map(|path| SearchDir {
                    source: "system".to_owned(),
                    path: expand_tokens(path, origin),
                }));
                deduplicate_search_dirs(search)
            };

            let mut matches = Vec::new();
            let mut searched = Vec::new();
            let mut seen_matches = BTreeSet::new();
            for location in &locations {
                searched.push(SearchLocation {
                    source: location.source.clone(),
                    path: display_path(&location.path),
                });
                let candidate_path = if needed.contains('/') {
                    location.path.clone()
                } else {
                    location.path.join(needed)
                };
                if let Ok(canonical) = fs::canonicalize(&candidate_path) {
                    if canonical.is_file() && seen_matches.insert(canonical.clone()) {
                        matches.push((canonical, location.clone()));
                    }
                }
            }

            let (status, resolved, selected_from) = match matches.first() {
                None => (EdgeStatus::Missing, None, None),
                Some((path, _)) if matches.len() == 1 => {
                    let location = &matches[0].1;
                    (
                        EdgeStatus::Resolved,
                        Some(path.clone()),
                        Some(SearchLocation {
                            source: location.source.clone(),
                            path: display_path(&location.path),
                        }),
                    )
                }
                Some((path, location)) => (
                    EdgeStatus::Ambiguous,
                    Some(path.clone()),
                    Some(SearchLocation {
                        source: location.source.clone(),
                        path: display_path(&location.path),
                    }),
                ),
            };
            let candidates = matches
                .iter()
                .map(|(path, _)| display_path(path))
                .collect::<Vec<_>>();
            edges.push(Edge {
                from: display_path(&requester),
                needed: needed.clone(),
                status,
                resolved: resolved.as_ref().map(|path| display_path(path)),
                selected_from,
                candidates,
                searched,
            });

            match status {
                EdgeStatus::Missing => diagnostics.push(Diagnostic {
                    code: "MISSING_LIBRARY".to_owned(),
                    message: format!(
                        "{} requires {needed}, but no search location contains it",
                        requester.display()
                    ),
                    path: Some(display_path(&requester)),
                }),
                EdgeStatus::Ambiguous => diagnostics.push(Diagnostic {
                    code: "AMBIGUOUS_LIBRARY".to_owned(),
                    message: format!(
                        "{} requires {needed}, which matches {} files; loader order selects {}",
                        requester.display(),
                        matches.len(),
                        matches[0].0.display()
                    ),
                    path: Some(display_path(&requester)),
                }),
                EdgeStatus::Resolved => {}
            }

            if let Some((resolved_path, _)) = matches.first() {
                if !objects.contains_key(resolved_path) {
                    if objects.len() >= MAX_OBJECTS {
                        return Err(ResolveError(format!(
                            "object limit exceeded ({MAX_OBJECTS}) while resolving {}",
                            requester.display()
                        )));
                    }
                    objects.insert(resolved_path.clone(), read_object(resolved_path)?);
                }
                let mut child_inherited = inherited_rpath.clone();
                if !has_runpath {
                    child_inherited.extend(local_rpath.iter().cloned());
                    child_inherited = deduplicate_search_dirs(child_inherited);
                }
                queue.push_back((resolved_path.clone(), child_inherited));
            }
        }
    }

    edges.sort_by(|left, right| {
        (&left.from, &left.needed, left.status).cmp(&(&right.from, &right.needed, right.status))
    });
    diagnostics.extend(find_cycles(&root, &edges));
    diagnostics.sort_by(|left, right| {
        (&left.code, &left.path, &left.message).cmp(&(&right.code, &right.path, &right.message))
    });

    let mut nodes = objects
        .iter()
        .map(|(path, object)| Node {
            path: display_path(path),
            class: object.metadata.class,
            machine: object.metadata.machine,
            soname: object.metadata.soname.clone(),
        })
        .collect::<Vec<_>>();
    nodes.sort_by(|left, right| left.path.cmp(&right.path));

    Ok(Report {
        root: display_path(&root),
        nodes,
        edges,
        diagnostics,
    })
}

fn read_object(path: &Path) -> Result<Object, ResolveError> {
    let file = File::open(path)
        .map_err(|error| ResolveError(format!("cannot read ELF {}: {error}", path.display())))?;
    let size = file
        .metadata()
        .map_err(|error| ResolveError(format!("cannot stat ELF {}: {error}", path.display())))?
        .len();
    if size > MAX_FILE_BYTES {
        return Err(ResolveError(format!(
            "ELF {} exceeds size limit of {MAX_FILE_BYTES} bytes",
            path.display()
        )));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| ResolveError(format!("cannot read ELF {}: {error}", path.display())))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(ResolveError(format!(
            "ELF {} exceeds size limit of {MAX_FILE_BYTES} bytes",
            path.display()
        )));
    }
    let metadata = parse_elf(&bytes)
        .map_err(|error| ResolveError(format!("invalid ELF {}: {error}", path.display())))?;
    Ok(Object { metadata })
}

fn expand_path_list(value: &str, origin: &Path, source: &str) -> Vec<SearchDir> {
    if value.is_empty() {
        return Vec::new();
    }
    value
        .split(':')
        .map(|entry| SearchDir {
            source: source.to_owned(),
            path: if entry.is_empty() {
                PathBuf::from(".")
            } else {
                expand_tokens(Path::new(entry), origin)
            },
        })
        .collect()
}

fn expand_tokens(path: &Path, origin: &Path) -> PathBuf {
    let value = path.to_string_lossy();
    let origin = origin.to_string_lossy();
    let expanded = value
        .replace("${ORIGIN}", &origin)
        .replace("$ORIGIN", &origin);
    PathBuf::from(expanded)
}

fn deduplicate_search_dirs(search: Vec<SearchDir>) -> Vec<SearchDir> {
    let mut seen = BTreeSet::new();
    search
        .into_iter()
        .filter(|location| seen.insert(location.path.clone()))
        .collect()
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn find_cycles(root: &Path, edges: &[Edge]) -> Vec<Diagnostic> {
    let mut graph = BTreeMap::<String, Vec<String>>::new();
    for edge in edges {
        if let Some(target) = &edge.resolved {
            graph
                .entry(edge.from.clone())
                .or_default()
                .push(target.clone());
        }
    }
    for targets in graph.values_mut() {
        targets.sort();
        targets.dedup();
    }

    let mut diagnostics = Vec::new();
    let mut colors = BTreeMap::<String, u8>::new();
    let mut active = Vec::<String>::new();
    let mut active_positions = BTreeMap::<String, usize>::new();
    let mut cycles = BTreeSet::<Vec<String>>::new();

    // Iterative DFS avoids consuming the process stack on a long but valid dependency chain.
    let start = display_path(root);
    let mut starts = vec![start];
    starts.extend(graph.keys().cloned());
    for start in starts {
        if colors.get(&start).copied().unwrap_or(0) != 0 {
            continue;
        }
        colors.insert(start.clone(), 1);
        active_positions.insert(start.clone(), active.len());
        active.push(start.clone());
        let mut stack = vec![(start, 0usize)];
        while let Some((node, next_index)) = stack.last_mut() {
            let targets = graph.get(node).map(Vec::as_slice).unwrap_or(&[]);
            if *next_index < targets.len() {
                let target = targets[*next_index].clone();
                *next_index += 1;
                match colors.get(&target).copied().unwrap_or(0) {
                    1 => {
                        if let Some(position) = active_positions.get(&target).copied() {
                            cycles.insert(canonical_cycle(&active[position..]));
                        }
                    }
                    0 => {
                        colors.insert(target.clone(), 1);
                        active_positions.insert(target.clone(), active.len());
                        active.push(target.clone());
                        stack.push((target, 0));
                    }
                    _ => {}
                }
            } else {
                let (finished, _) = stack.pop().expect("DFS frame exists");
                active.pop();
                active_positions.remove(&finished);
                colors.insert(finished, 2);
            }
        }
    }
    for cycle in cycles {
        let mut chain = cycle.clone();
        if let Some(first) = cycle.first() {
            chain.push(first.clone());
        }
        diagnostics.push(Diagnostic {
            code: "DEPENDENCY_CYCLE".to_owned(),
            message: format!("dependency cycle: {}", chain.join(" -> ")),
            path: cycle.first().cloned(),
        });
    }
    diagnostics
}

fn canonical_cycle(cycle: &[String]) -> Vec<String> {
    if cycle.is_empty() {
        return Vec::new();
    }
    let first = (0..cycle.len())
        .min_by(|left, right| cycle[*left].cmp(&cycle[*right]))
        .unwrap_or(0);
    (0..cycle.len())
        .map(|offset| cycle[(first + offset) % cycle.len()].clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{find_cycles, Edge, EdgeStatus};
    use std::path::Path;

    #[test]
    fn reports_deterministic_cycle_chains() {
        let edges = vec![
            edge("/a", "/b"),
            edge("/b", "/c"),
            edge("/c", "/a"),
            edge("/a", "/b"),
        ];
        let diagnostics = find_cycles(Path::new("/a"), &edges);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, "DEPENDENCY_CYCLE");
        assert_eq!(
            diagnostics[0].message,
            "dependency cycle: /a -> /b -> /c -> /a"
        );
    }

    fn edge(from: &str, target: &str) -> Edge {
        Edge {
            from: from.to_owned(),
            needed: target.to_owned(),
            status: EdgeStatus::Resolved,
            resolved: Some(target.to_owned()),
            selected_from: None,
            candidates: vec![target.to_owned()],
            searched: Vec::new(),
        }
    }
}
