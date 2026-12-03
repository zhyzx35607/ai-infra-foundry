use crate::manifest::Manifest;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// A deterministic metadata finding about the logical tensor map or shard ranges.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CoverageFinding {
    pub code: String,
    pub tensor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shard: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
    pub detail: String,
}

#[derive(Clone)]
struct LogicalRange<'a> {
    start: u64,
    end: u64,
    shard: &'a str,
}

fn finding(
    code: &str,
    tensor: &str,
    shard: Option<&str>,
    offset: Option<u64>,
    length: Option<u64>,
    detail: String,
) -> CoverageFinding {
    CoverageFinding {
        code: code.to_owned(),
        tensor: tensor.to_owned(),
        shard: shard.map(str::to_owned),
        offset,
        length,
        detail,
    }
}

/// Finds logical holes, repeated/overlapping logical assignments, and assignments
/// whose physical or logical byte ranges exceed their declared objects.
///
/// The model validator is responsible for rejecting arithmetic overflow and
/// unresolved references. This function still handles either defensively so it
/// remains safe to call on a partially constructed manifest.
pub fn analyze_coverage(manifest: &Manifest) -> Vec<CoverageFinding> {
    let tensors: BTreeMap<_, _> = manifest
        .tensors
        .iter()
        .map(|tensor| (tensor.name.as_str(), tensor))
        .collect();
    let shards: BTreeMap<_, _> = manifest
        .shards
        .iter()
        .map(|shard| (shard.id.as_str(), shard))
        .collect();
    let mut by_tensor: BTreeMap<&str, Vec<LogicalRange<'_>>> = BTreeMap::new();
    let mut findings = Vec::new();

    for assignment in &manifest.assignments {
        let tensor_name = assignment.tensor.as_str();
        let Some(tensor) = tensors.get(tensor_name) else {
            continue;
        };
        let shard_name = assignment.shard.as_str();
        let Some(shard) = shards.get(shard_name) else {
            continue;
        };

        let Some(shard_end) = assignment.shard_offset.checked_add(assignment.length) else {
            findings.push(finding(
                "out_of_range",
                tensor_name,
                Some(shard_name),
                Some(assignment.shard_offset),
                Some(assignment.length),
                "shard byte range overflows u64".to_owned(),
            ));
            continue;
        };
        if shard_end > shard.size_bytes {
            findings.push(finding(
                "out_of_range",
                tensor_name,
                Some(shard_name),
                Some(assignment.shard_offset),
                Some(assignment.length),
                format!(
                    "shard byte range ends at {shard_end}, beyond declared shard size {}",
                    shard.size_bytes
                ),
            ));
        }

        let Some(logical_end) = assignment.tensor_offset.checked_add(assignment.length) else {
            findings.push(finding(
                "out_of_range",
                tensor_name,
                Some(shard_name),
                Some(assignment.tensor_offset),
                Some(assignment.length),
                "tensor byte range overflows u64".to_owned(),
            ));
            continue;
        };
        if logical_end > tensor.size_bytes {
            findings.push(finding(
                "out_of_range",
                tensor_name,
                Some(shard_name),
                Some(assignment.tensor_offset),
                Some(assignment.length),
                format!(
                    "tensor byte range ends at {logical_end}, beyond declared tensor size {}",
                    tensor.size_bytes
                ),
            ));
        }
        by_tensor
            .entry(tensor_name)
            .or_default()
            .push(LogicalRange {
                start: assignment.tensor_offset,
                end: logical_end,
                shard: shard_name,
            });
    }

    for tensor in &manifest.tensors {
        let ranges = by_tensor.entry(&tensor.name).or_default();
        ranges.sort_by(|left, right| {
            left.start
                .cmp(&right.start)
                .then_with(|| left.end.cmp(&right.end))
                .then_with(|| left.shard.cmp(right.shard))
        });

        let mut seen_exact = BTreeSet::new();
        let mut furthest_end = 0;
        let mut furthest_range: Option<&LogicalRange<'_>> = None;
        let mut covered_until = 0;
        for range in ranges.iter() {
            if range.start == range.end {
                continue;
            }

            let is_duplicate = !seen_exact.insert((range.start, range.end));
            if is_duplicate {
                findings.push(finding(
                    "duplicate_assignment",
                    &tensor.name,
                    Some(range.shard),
                    Some(range.start),
                    Some(range.end - range.start),
                    format!(
                        "logical range [{}, {}) is assigned more than once",
                        range.start, range.end
                    ),
                ));
            } else if let Some(previous) = furthest_range {
                if range.start < furthest_end {
                    findings.push(finding(
                        "overlapping_assignment",
                        &tensor.name,
                        Some(range.shard),
                        Some(range.start),
                        Some(range.end - range.start),
                        format!(
                            "logical range [{}, {}) overlaps [{}, {}) from shard {}",
                            range.start, range.end, previous.start, previous.end, previous.shard
                        ),
                    ));
                }
            }

            if range.start < tensor.size_bytes {
                if range.start > covered_until {
                    findings.push(finding(
                        "missing_coverage",
                        &tensor.name,
                        None,
                        Some(covered_until),
                        Some(range.start - covered_until),
                        format!(
                            "logical range [{covered_until}, {}) has no assignment",
                            range.start
                        ),
                    ));
                }
                covered_until = covered_until.max(range.end.min(tensor.size_bytes));
            }

            if range.end > furthest_end {
                furthest_end = range.end;
                furthest_range = Some(range);
            }
        }
        if covered_until < tensor.size_bytes {
            findings.push(finding(
                "missing_coverage",
                &tensor.name,
                None,
                Some(covered_until),
                Some(tensor.size_bytes - covered_until),
                format!(
                    "logical range [{covered_until}, {}) has no assignment",
                    tensor.size_bytes
                ),
            ));
        }
    }

    findings.sort_by(|left, right| {
        left.code
            .cmp(&right.code)
            .then_with(|| left.tensor.cmp(&right.tensor))
            .then_with(|| left.offset.cmp(&right.offset))
            .then_with(|| left.shard.cmp(&right.shard))
            .then_with(|| left.length.cmp(&right.length))
            .then_with(|| left.detail.cmp(&right.detail))
    });
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{Assignment, Shard, Tensor};
    use std::path::PathBuf;

    fn manifest(assignments: Vec<Assignment>) -> Manifest {
        Manifest {
            format_version: 1,
            shards: vec![Shard {
                id: "s0".to_owned(),
                path: PathBuf::from("s0.bin"),
                size_bytes: 8,
                sha256: "0".repeat(64),
            }],
            tensors: vec![Tensor {
                name: "weight".to_owned(),
                size_bytes: 8,
            }],
            assignments,
        }
    }

    fn assignment(tensor_offset: u64, shard_offset: u64, length: u64) -> Assignment {
        Assignment {
            tensor: "weight".to_owned(),
            tensor_offset,
            shard: "s0".to_owned(),
            shard_offset,
            length,
            sha256: "0".repeat(64),
        }
    }

    #[test]
    fn finds_holes_duplicates_overlaps_and_both_range_bounds() {
        let report = analyze_coverage(&manifest(vec![
            assignment(0, 0, 4),
            assignment(0, 4, 4),
            assignment(3, 0, 3),
            assignment(7, 7, 3),
        ]));
        let codes: Vec<_> = report.iter().map(|item| item.code.as_str()).collect();

        assert!(codes.contains(&"duplicate_assignment"));
        assert!(codes.contains(&"overlapping_assignment"));
        assert!(codes.contains(&"missing_coverage"));
        assert_eq!(
            codes.iter().filter(|code| **code == "out_of_range").count(),
            2
        );
    }

    #[test]
    fn complete_disjoint_ranges_have_no_coverage_findings() {
        let mut manifest = manifest(vec![assignment(0, 0, 4), assignment(4, 4, 4)]);
        manifest.shards[0].size_bytes = 8;
        assert!(analyze_coverage(&manifest).is_empty());
    }
}
