use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{BufRead, Read};

pub const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;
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
pub struct PlannedObject {
    pub id: String,
    pub expected_generation: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub snapshot_generation: u64,
    pub reachable_bytes: u64,
    pub reclaim_candidate_bytes: u64,
    pub protected_bytes: u64,
    pub reachable: Vec<String>,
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
    pub reclaimed_bytes: u64,
}

fn read_bounded<R: Read>(reader: R, max: usize) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    reader.take((max + 1) as u64).read_to_end(&mut data).map_err(|e| e.to_string())?;
    if data.len() > max { return Err(format!("input exceeds {max} bytes")); }
    Ok(data)
}

/// Parse and validate a bounded JSON manifest.
///
/// # Errors
/// Returns an error for oversized input, invalid JSON, or invalid roots and limits.
pub fn parse_manifest<R: Read>(reader: R) -> Result<Manifest, String> {
    let data = read_bounded(reader, MAX_MANIFEST_BYTES)?;
    let value: Manifest = serde_json::from_slice(&data).map_err(|e| format!("manifest: {e}"))?;
    if value.roots.len() + value.leases.len() > MAX_RECORDS
        || value.roots.iter().any(|id| !valid_id(id))
        || value.leases.iter().any(|lease| !valid_id(&lease.root))
    { return Err("manifest has invalid or excessive roots or leases".into()); }
    if value.grace_generations > 1_000_000 { return Err("grace_generations exceeds limit".into()); }
    Ok(value)
}

fn valid_id(id: &str) -> bool { !id.is_empty() && id.len() <= 256 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b)) }

/// Parse bounded JSONL records, returning valid objects and per-record diagnostics.
///
/// # Errors
/// Returns an error when the index or record count exceeds its global bound, or on I/O failure.
pub fn parse_index<R: BufRead>(reader: R) -> Result<(BTreeMap<String, ObjectRecord>, Vec<String>), String> {
    let mut records = BTreeMap::new();
    let mut malformed = Vec::new();
    let mut total = 0usize;
    for (line_no, line) in reader.split(b'\n').enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.is_empty() { continue; }
        total = total.checked_add(line.len() + 1).ok_or("index size overflow")?;
        if total > MAX_INDEX_BYTES { return Err(format!("index exceeds {MAX_INDEX_BYTES} bytes")); }
        if records.len() + malformed.len() >= MAX_RECORDS { return Err(format!("index exceeds {MAX_RECORDS} records")); }
        if line.len() > MAX_RECORD_BYTES { malformed.push(format!("line {} exceeds record limit", line_no + 1)); continue; }
        match serde_json::from_slice::<ObjectRecord>(&line) {
            Ok(record) if valid_id(&record.id) && record.references.len() <= MAX_REFERENCES && record.references.iter().all(|r| valid_id(r)) => {
                if records.contains_key(&record.id) { malformed.push(format!("line {} duplicates id {}", line_no + 1, record.id)); }
                else { records.insert(record.id.clone(), record); }
            }
            _ => malformed.push(format!("line {} is invalid", line_no + 1)),
        }
    }
    Ok((records, malformed))
}

fn cycles(records: &BTreeMap<String, ObjectRecord>, reachable: &BTreeSet<String>) -> Vec<Vec<String>> {
    let mut found = BTreeSet::new();
    let mut visited = BTreeSet::new();
    for start in reachable {
        if visited.contains(start) { continue; }
        let mut active = vec![start.clone()];
        let mut active_positions = BTreeMap::from([(start.clone(), 0usize)]);
        let mut stack = vec![(start.clone(), 0usize)];
        visited.insert(start.clone());
        while let Some((id, next_reference)) = stack.last_mut() {
            let Some(record) = records.get(id) else { stack.pop(); continue; };
            if *next_reference == record.references.len() {
                let finished = id.clone();
                stack.pop();
                active.pop();
                active_positions.remove(&finished);
                continue;
            }
            let child = record.references[*next_reference].clone();
            *next_reference += 1;
            if !reachable.contains(&child) { continue; }
            if let Some(position) = active_positions.get(&child) {
                let mut cycle = active[*position..].to_vec();
                cycle.push(child);
                found.insert(cycle);
            } else if visited.insert(child.clone()) {
                active_positions.insert(child.clone(), active.len());
                active.push(child.clone());
                stack.push((child, 0));
            }
        }
    }
    found.into_iter().collect()
}

#[must_use]
pub fn plan(manifest: &Manifest, records: &BTreeMap<String, ObjectRecord>, mut malformed: Vec<String>) -> Report {
    let mut dangling = BTreeSet::new();
    let mut roots: BTreeSet<String> = manifest.roots.iter().cloned().collect();
    for lease in &manifest.leases {
        if lease.expires_generation >= manifest.snapshot_generation { roots.insert(lease.root.clone()); }
    }
    for root in &roots { if !records.contains_key(root) { dangling.insert(format!("root:{root}")); } }
    for record in records.values() { for child in &record.references { if !records.contains_key(child) { dangling.insert(format!("{}->{child}", record.id)); } } }
    let uncertain = !dangling.is_empty() || !malformed.is_empty();
    let mut reachable = BTreeSet::new();
    let mut queue: VecDeque<String> = roots.into_iter().filter(|root| records.contains_key(root)).collect();
    while let Some(id) = queue.pop_front() {
        if !reachable.insert(id.clone()) { continue; }
        if let Some(record) = records.get(&id) { for child in &record.references { if records.contains_key(child) && !reachable.contains(child) { queue.push_back(child.clone()); } } }
    }
    let mut candidates = Vec::new();
    let mut protected = Vec::new();
    let mut reachable_bytes = 0u64;
    let mut candidate_bytes = 0u64;
    let mut protected_bytes = 0u64;
    for record in records.values() {
        if reachable.contains(&record.id) { reachable_bytes = reachable_bytes.saturating_add(record.bytes); }
        else if uncertain || record.generation >= manifest.snapshot_generation.saturating_sub(manifest.grace_generations) {
            protected.push(record.id.clone());
            protected_bytes = protected_bytes.saturating_add(record.bytes);
        } else {
            candidates.push(PlannedObject { id: record.id.clone(), expected_generation: record.generation, bytes: record.bytes });
            candidate_bytes = candidate_bytes.saturating_add(record.bytes);
        }
    }
    malformed.sort();
    let candidate_ids: Vec<String> = candidates.iter().map(|object| object.id.clone()).collect();
    Report {
        snapshot_generation: manifest.snapshot_generation,
        reachable_bytes,
        reclaim_candidate_bytes: candidate_bytes,
        protected_bytes,
        reachable: reachable.iter().cloned().collect(),
        reclaim_candidates: candidate_ids,
        protected_objects: protected,
        dangling_references: dangling.into_iter().collect(),
        cycles: cycles(records, &reachable),
        malformed_records: malformed,
        deletion_phase_one: candidates.clone(),
        deletion_phase_two: candidates,
    }
}

/// Validate an existing plan against the current manifest and index.
#[must_use]
pub fn validate(plan: &Report, manifest: &Manifest, records: &BTreeMap<String, ObjectRecord>, malformed: &[String]) -> ValidationReport {
    let current = self::plan(manifest, records, malformed.to_vec());
    let mut safe = Vec::new();
    let mut rejected = Vec::new();
    let current_candidates: BTreeMap<&str, &PlannedObject> = current.deletion_phase_one.iter().map(|object| (object.id.as_str(), object)).collect();
    let mut reclaimed_bytes = 0u64;
    for object in &plan.deletion_phase_two {
        if current_candidates.get(object.id.as_str()).is_some_and(|current| current.expected_generation == object.expected_generation && current.bytes == object.bytes) {
            safe.push(object.id.clone());
            reclaimed_bytes = reclaimed_bytes.saturating_add(object.bytes);
        } else { rejected.push(object.id.clone()); }
    }
    ValidationReport { valid: rejected.is_empty(), safe_to_delete: safe, rejected, reclaimed_bytes }
}
