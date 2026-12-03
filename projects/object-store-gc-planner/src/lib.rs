use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{BufRead, Read};

pub const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_PLAN_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_RECORD_BYTES: usize = 64 * 1024;
pub const MAX_RECORDS: usize = 100_000;
pub const MAX_REFERENCES: usize = 4096;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub roots: Vec<String>,
    #[serde(default)]
    pub leases: Vec<Lease>,
    pub snapshot_generation: u64,
    pub grace_generations: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    pub root: String,
    pub expires_generation: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectRecord {
    pub id: String,
    pub bytes: u64,
    pub generation: u64,
    #[serde(default)]
    pub references: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PlannedObject {
    pub id: String,
    pub expected_generation: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub snapshot_generation: u64,
    pub reachable_bytes: u128,
    pub reclaim_candidate_bytes: u128,
    pub protected_bytes: u128,
    pub reachable: Vec<String>,
    pub unreachable: Vec<String>,
    pub reclaim_candidates: Vec<String>,
    pub protected_objects: Vec<String>,
    pub dangling_references: Vec<String>,
    pub cycles: Vec<Vec<String>>,
    pub malformed_records: Vec<String>,
    pub deletion_phase_one: Vec<PlannedObject>,
    pub deletion_phase_two: Vec<PlannedObject>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ValidationReport {
    pub valid: bool,
    pub safe_to_delete: Vec<String>,
    pub rejected: Vec<String>,
    pub reclaimed_bytes: u128,
    pub issues: Vec<String>,
}

fn read_bounded<R: Read>(reader: R, max: usize) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    reader
        .take((max + 1) as u64)
        .read_to_end(&mut data)
        .map_err(|error| error.to_string())?;
    if data.len() > max {
        return Err(format!("input exceeds {max} bytes"));
    }
    Ok(data)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
}

/// Parse and validate a bounded JSON manifest.
///
/// # Errors
/// Returns an error for oversized input, invalid JSON, or invalid roots and limits.
pub fn parse_manifest<R: Read>(reader: R) -> Result<Manifest, String> {
    let data = read_bounded(reader, MAX_MANIFEST_BYTES)?;
    let manifest: Manifest =
        serde_json::from_slice(&data).map_err(|error| format!("manifest: {error}"))?;
    let root_count = manifest
        .roots
        .len()
        .checked_add(manifest.leases.len())
        .ok_or("manifest root count overflow")?;
    if root_count > MAX_RECORDS
        || manifest.roots.iter().any(|id| !valid_id(id))
        || manifest.leases.iter().any(|lease| !valid_id(&lease.root))
    {
        return Err("manifest has invalid or excessive roots or leases".into());
    }
    if manifest.grace_generations > 1_000_000 {
        return Err("grace_generations exceeds limit".into());
    }
    Ok(manifest)
}

/// Parse a bounded JSONL object index, returning valid objects and per-record diagnostics.
///
/// # Errors
/// Returns an error when the index or record count exceeds its global bound, or on I/O failure.
pub fn parse_index<R: BufRead>(
    reader: R,
) -> Result<(BTreeMap<String, ObjectRecord>, Vec<String>), String> {
    let data = read_bounded(reader, MAX_INDEX_BYTES)?;
    let mut records = BTreeMap::new();
    let mut malformed = Vec::new();

    for (line_index, line) in data.split(|byte| *byte == b'\n').enumerate() {
        if line.is_empty() {
            continue;
        }
        if records.len() + malformed.len() >= MAX_RECORDS {
            return Err(format!("index exceeds {MAX_RECORDS} records"));
        }
        if line.len() > MAX_RECORD_BYTES {
            malformed.push(format!("line {} exceeds record limit", line_index + 1));
            continue;
        }

        match serde_json::from_slice::<ObjectRecord>(line) {
            Ok(record)
                if valid_id(&record.id)
                    && record.references.len() <= MAX_REFERENCES
                    && record
                        .references
                        .iter()
                        .all(|reference| valid_id(reference)) =>
            {
                if records.contains_key(&record.id) {
                    malformed.push(format!(
                        "line {} duplicates id {}",
                        line_index + 1,
                        record.id
                    ));
                } else {
                    records.insert(record.id.clone(), record);
                }
            }
            _ => malformed.push(format!("line {} is invalid", line_index + 1)),
        }
    }
    Ok((records, malformed))
}

fn plan_shape_issues(report: &Report) -> Vec<String> {
    let mut issues = Vec::new();
    if report.deletion_phase_one.len() > MAX_RECORDS
        || report.deletion_phase_two.len() > MAX_RECORDS
    {
        issues.push("deletion phase exceeds the record limit".into());
    }

    let mut phase_one = BTreeMap::new();
    for object in &report.deletion_phase_one {
        if !valid_id(&object.id) {
            issues.push(format!("phase one has invalid object id {:?}", object.id));
        }
        if phase_one.insert(object.id.as_str(), object).is_some() {
            issues.push(format!("phase one repeats object id {}", object.id));
        }
    }

    let mut phase_two_ids = BTreeSet::new();
    for object in &report.deletion_phase_two {
        if !valid_id(&object.id) {
            issues.push(format!("phase two has invalid object id {:?}", object.id));
        }
        if !phase_two_ids.insert(object.id.as_str()) {
            issues.push(format!("phase two repeats object id {}", object.id));
        }
        if phase_one.get(object.id.as_str()).copied() != Some(object) {
            issues.push(format!(
                "phase two object {} is absent from or differs from phase one",
                object.id
            ));
        }
    }

    let phase_one_ids: Vec<&str> = report
        .deletion_phase_one
        .iter()
        .map(|object| object.id.as_str())
        .collect();
    if report.reclaim_candidates != phase_one_ids {
        issues.push("reclaim_candidates does not match deletion phase one".into());
    }
    let phase_one_bytes: u128 = report
        .deletion_phase_one
        .iter()
        .map(|object| u128::from(object.bytes))
        .sum();
    if report.reclaim_candidate_bytes != phase_one_bytes {
        issues.push("reclaim_candidate_bytes does not match deletion phase one".into());
    }
    issues
}

/// Parse a bounded JSON deletion plan and check its internal phase preconditions.
///
/// # Errors
/// Returns an error for oversized input, invalid JSON, or inconsistent phase contents.
pub fn parse_plan<R: Read>(reader: R) -> Result<Report, String> {
    let data = read_bounded(reader, MAX_PLAN_BYTES)?;
    let report: Report = serde_json::from_slice(&data).map_err(|error| format!("plan: {error}"))?;
    let issues = plan_shape_issues(&report);
    if !issues.is_empty() {
        return Err(format!("plan is inconsistent: {}", issues.join("; ")));
    }
    Ok(report)
}

fn cycles(records: &BTreeMap<String, ObjectRecord>) -> Vec<Vec<String>> {
    let ids: Vec<&str> = records.keys().map(String::as_str).collect();
    let index_by_id: BTreeMap<&str, usize> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| (*id, index))
        .collect();
    let mut graph = Vec::with_capacity(ids.len());
    for id in &ids {
        let mut children: Vec<usize> = records[*id]
            .references
            .iter()
            .filter_map(|child| index_by_id.get(child.as_str()).copied())
            .collect();
        children.sort_unstable();
        children.dedup();
        graph.push(children);
    }

    let mut reverse_graph = vec![Vec::new(); ids.len()];
    for (parent, children) in graph.iter().enumerate() {
        for child in children {
            reverse_graph[*child].push(parent);
        }
    }

    let mut visited = vec![false; ids.len()];
    let mut finish_order = Vec::with_capacity(ids.len());
    for start in 0..ids.len() {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        let mut stack = vec![(start, 0usize)];
        while let Some((node, next_child)) = stack.last_mut() {
            if *next_child == graph[*node].len() {
                finish_order.push(*node);
                stack.pop();
                continue;
            }
            let child = graph[*node][*next_child];
            *next_child += 1;
            if !visited[child] {
                visited[child] = true;
                stack.push((child, 0));
            }
        }
    }

    let mut assigned = vec![false; ids.len()];
    let mut cyclic_components = Vec::new();
    for start in finish_order.into_iter().rev() {
        if assigned[start] {
            continue;
        }
        assigned[start] = true;
        let mut stack = vec![start];
        let mut component = Vec::new();
        while let Some(node) = stack.pop() {
            component.push(node);
            for child in reverse_graph[node].iter().rev() {
                if !assigned[*child] {
                    assigned[*child] = true;
                    stack.push(*child);
                }
            }
        }

        if component.len() > 1 || graph[component[0]].contains(&component[0]) {
            component.sort_unstable();
            cyclic_components.push(
                component
                    .into_iter()
                    .map(|index| ids[index].to_owned())
                    .collect(),
            );
        }
    }
    cyclic_components.sort_unstable();
    cyclic_components
}

/// Build a deterministic mark-and-sweep report from a manifest and parsed object index.
#[must_use]
pub fn plan(
    manifest: &Manifest,
    records: &BTreeMap<String, ObjectRecord>,
    mut malformed: Vec<String>,
) -> Report {
    let mut dangling = BTreeSet::new();
    let mut roots: BTreeSet<String> = manifest.roots.iter().cloned().collect();
    for lease in &manifest.leases {
        if lease.expires_generation >= manifest.snapshot_generation {
            roots.insert(lease.root.clone());
        }
    }

    for root in &roots {
        if !records.contains_key(root) {
            dangling.insert(format!("root:{root}"));
        }
    }
    for record in records.values() {
        for child in &record.references {
            if !records.contains_key(child) {
                dangling.insert(format!("{}->{child}", record.id));
            }
        }
    }

    let uncertain = !dangling.is_empty() || !malformed.is_empty();
    let mut reachable = BTreeSet::new();
    let mut queue: VecDeque<String> = roots
        .into_iter()
        .filter(|root| records.contains_key(root))
        .collect();
    while let Some(id) = queue.pop_front() {
        if !reachable.insert(id.clone()) {
            continue;
        }
        if let Some(record) = records.get(&id) {
            for child in &record.references {
                if records.contains_key(child) && !reachable.contains(child) {
                    queue.push_back(child.clone());
                }
            }
        }
    }

    let mut unreachable = Vec::new();
    let mut candidates = Vec::new();
    let mut protected = Vec::new();
    let mut reachable_bytes = 0u128;
    let mut candidate_bytes = 0u128;
    let mut protected_bytes = 0u128;
    let grace_cutoff = manifest
        .snapshot_generation
        .saturating_sub(manifest.grace_generations);

    for record in records.values() {
        if reachable.contains(&record.id) {
            reachable_bytes += u128::from(record.bytes);
            continue;
        }

        unreachable.push(record.id.clone());
        if uncertain || record.generation >= grace_cutoff {
            protected.push(record.id.clone());
            protected_bytes += u128::from(record.bytes);
        } else {
            candidates.push(PlannedObject {
                id: record.id.clone(),
                expected_generation: record.generation,
                bytes: record.bytes,
            });
            candidate_bytes += u128::from(record.bytes);
        }
    }
    malformed.sort();
    let candidate_ids: Vec<String> = candidates.iter().map(|object| object.id.clone()).collect();

    Report {
        snapshot_generation: manifest.snapshot_generation,
        reachable_bytes,
        reclaim_candidate_bytes: candidate_bytes,
        protected_bytes,
        reachable: reachable.into_iter().collect(),
        unreachable,
        reclaim_candidates: candidate_ids,
        protected_objects: protected,
        dangling_references: dangling.into_iter().collect(),
        cycles: cycles(records),
        malformed_records: malformed,
        deletion_phase_one: candidates.clone(),
        deletion_phase_two: candidates,
    }
}

/// Validate phase-two deletion entries against a fresh manifest and object index.
#[must_use]
pub fn validate(
    report: &Report,
    manifest: &Manifest,
    records: &BTreeMap<String, ObjectRecord>,
    malformed: &[String],
) -> ValidationReport {
    let mut issues = plan_shape_issues(report);
    let current = self::plan(manifest, records, malformed.to_vec());
    let current_candidates: BTreeMap<&str, &PlannedObject> = current
        .deletion_phase_one
        .iter()
        .map(|object| (object.id.as_str(), object))
        .collect();
    let mut safe = Vec::new();
    let mut rejected = BTreeSet::new();
    let mut reclaimed_bytes = 0u128;
    let shape_valid = issues.is_empty();

    for object in &report.deletion_phase_two {
        if !shape_valid {
            rejected.insert(object.id.clone());
        } else if current_candidates
            .get(object.id.as_str())
            .is_some_and(|current| **current == *object)
        {
            safe.push(object.id.clone());
            reclaimed_bytes += u128::from(object.bytes);
        } else {
            rejected.insert(object.id.clone());
        }
    }

    if !rejected.is_empty() && issues.is_empty() {
        issues.push("one or more phase-two objects changed or are no longer eligible".into());
    }
    ValidationReport {
        valid: issues.is_empty(),
        safe_to_delete: safe,
        rejected: rejected.into_iter().collect(),
        reclaimed_bytes,
        issues,
    }
}
