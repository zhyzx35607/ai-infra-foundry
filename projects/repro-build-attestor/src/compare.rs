use crate::{Artifact, Attestation, Dependency, SourceFile};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The strongest conclusion supported by the pairwise comparison.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Classification {
    ByteIdentical,
    MetadataOnly,
    DependencyDivergence,
    EnvironmentDivergence,
    SectionDivergence,
    UnexplainedBuildDifference,
}

/// Compact comparison evidence, with differences grouped by manifest section.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ComparisonReport {
    pub classification: Classification,
    pub same_output_bytes: bool,
    pub changed_sections: Vec<String>,
    pub details: BTreeMap<String, Vec<String>>,
}

/// Compare two attestations, ignoring ordering of files and dependency records.
pub fn compare(left: &Attestation, right: &Attestation) -> ComparisonReport {
    let mut details = BTreeMap::<String, Vec<String>>::new();
    compare_sources(
        &left.manifest.source_files,
        &right.manifest.source_files,
        &mut details,
    );
    compare_value_maps(
        "environment",
        &left.manifest.environment,
        &right.manifest.environment,
        "environment",
        &left.manifest.volatile_fields,
        &right.manifest.volatile_fields,
        &mut details,
    );
    if sorted_strings(&left.manifest.environment_allowlist)
        != sorted_strings(&right.manifest.environment_allowlist)
    {
        details.insert(
            "environment_allowlist".into(),
            vec!["environment_allowlist".into()],
        );
    }
    compare_value_maps(
        "toolchain",
        &left.manifest.toolchain,
        &right.manifest.toolchain,
        "toolchain",
        &left.manifest.volatile_fields,
        &right.manifest.volatile_fields,
        &mut details,
    );
    compare_dependencies(
        &left.manifest.dependencies,
        &right.manifest.dependencies,
        &mut details,
    );
    compare_value_maps(
        "build_inputs",
        &left.manifest.build_inputs,
        &right.manifest.build_inputs,
        "build_inputs",
        &left.manifest.volatile_fields,
        &right.manifest.volatile_fields,
        &mut details,
    );

    let same_output_bytes = output_bytes_match(&left.manifest.artifacts, &right.manifest.artifacts);
    compare_artifacts(
        &left.manifest.artifacts,
        &right.manifest.artifacts,
        &mut details,
    );

    if left.schema_version != right.schema_version {
        details.insert(
            "attestation_schema_version".into(),
            vec!["schema_version".into()],
        );
    }
    if left.manifest.schema_version != right.manifest.schema_version {
        details.insert("schema_version".into(), vec!["schema_version".into()]);
    }
    if sorted_strings(&left.manifest.volatile_fields)
        != sorted_strings(&right.manifest.volatile_fields)
    {
        details.insert("normalization".into(), vec!["volatile_fields".into()]);
    }
    if sorted_strings(&left.omitted_fields) != sorted_strings(&right.omitted_fields) {
        details.insert("omissions".into(), vec!["omitted_fields".into()]);
    }
    let metadata_changed = left.manifest.name != right.manifest.name;
    if metadata_changed {
        details.insert("metadata".into(), vec!["name".into()]);
    }

    let reproducibility_changed = [
        "source_files",
        "toolchain",
        "dependencies",
        "environment",
        "environment_allowlist",
        "build_inputs",
        "schema_version",
        "attestation_schema_version",
        "normalization",
        "omissions",
    ]
    .iter()
    .any(|section| details.contains_key(*section));

    // A digest mismatch without a corresponding manifest section change signals
    // an inconsistent or tampered attestation and is itself a section difference.
    if left.manifest_sha256 != right.manifest_sha256
        && !reproducibility_changed
        && !metadata_changed
        && same_output_bytes
    {
        details.insert("manifest_digest".into(), vec!["manifest_sha256".into()]);
    }

    let mut changed_sections = details.keys().cloned().collect::<Vec<_>>();
    changed_sections.sort();

    let classification = if details.contains_key("dependencies") {
        Classification::DependencyDivergence
    } else if details.contains_key("environment") || details.contains_key("environment_allowlist") {
        Classification::EnvironmentDivergence
    } else if reproducibility_changed || details.contains_key("manifest_digest") {
        Classification::SectionDivergence
    } else if !same_output_bytes {
        Classification::UnexplainedBuildDifference
    } else if metadata_changed || details.contains_key("artifacts") {
        Classification::MetadataOnly
    } else if left.manifest_sha256 == right.manifest_sha256 {
        Classification::ByteIdentical
    } else {
        Classification::MetadataOnly
    };

    ComparisonReport {
        classification,
        same_output_bytes,
        changed_sections,
        details,
    }
}

fn sorted_strings(values: &[String]) -> Vec<&str> {
    let mut result = values.iter().map(String::as_str).collect::<Vec<_>>();
    result.sort_unstable();
    result
}

fn compare_sources(
    left: &[SourceFile],
    right: &[SourceFile],
    details: &mut BTreeMap<String, Vec<String>>,
) {
    let left = left
        .iter()
        .map(|value| (&value.path, value))
        .collect::<BTreeMap<_, _>>();
    let right = right
        .iter()
        .map(|value| (&value.path, value))
        .collect::<BTreeMap<_, _>>();
    let keys = left
        .keys()
        .chain(right.keys())
        .copied()
        .collect::<BTreeSet<_>>();
    let changed = keys
        .into_iter()
        .filter(|path| left.get(path) != right.get(path))
        .map(|path| path.to_string())
        .collect::<Vec<_>>();
    insert_if_changed("source_files", changed, details);
}

fn compare_value_maps(
    section: &str,
    left: &BTreeMap<String, Value>,
    right: &BTreeMap<String, Value>,
    root: &str,
    left_volatile: &[String],
    right_volatile: &[String],
    details: &mut BTreeMap<String, Vec<String>>,
) {
    let policies = left_volatile
        .iter()
        .chain(right_volatile)
        .cloned()
        .collect::<BTreeSet<_>>();
    let left = normalized_map(left, root, &policies);
    let right = normalized_map(right, root, &policies);
    let keys = left
        .keys()
        .chain(right.keys())
        .cloned()
        .collect::<BTreeSet<_>>();
    let changed = keys
        .into_iter()
        .filter(|key| left.get(key) != right.get(key))
        .collect();
    insert_if_changed(section, changed, details);
}

fn normalized_map(
    values: &BTreeMap<String, Value>,
    root: &str,
    volatile_fields: &BTreeSet<String>,
) -> BTreeMap<String, Value> {
    let mut normalized = values.clone();
    for pointer in volatile_fields {
        let Some(parts) = pointer_segments(pointer) else {
            continue;
        };
        if parts.first().map(String::as_str) != Some(root) {
            continue;
        }
        match parts.as_slice() {
            [_] => normalized.clear(),
            [_, key] => {
                normalized.remove(key);
            }
            [_, key, rest @ ..] => {
                if let Some(value) = normalized.get_mut(key) {
                    remove_pointer(value, rest);
                }
            }
            [] => {}
        }
    }
    normalized
}

fn pointer_segments(pointer: &str) -> Option<Vec<String>> {
    if !pointer.starts_with('/') {
        return None;
    }
    pointer[1..]
        .split('/')
        .map(|segment| {
            let mut decoded = String::new();
            let mut chars = segment.chars();
            while let Some(character) = chars.next() {
                if character == '~' {
                    match chars.next()? {
                        '0' => decoded.push('~'),
                        '1' => decoded.push('/'),
                        _ => return None,
                    }
                } else {
                    decoded.push(character);
                }
            }
            Some(decoded)
        })
        .collect()
}

fn remove_pointer(value: &mut Value, path: &[String]) {
    if path.is_empty() {
        return;
    }
    if path.len() == 1 {
        if let Some(object) = value.as_object_mut() {
            object.remove(&path[0]);
        } else if let (Some(array), Ok(index)) = (value.as_array_mut(), path[0].parse::<usize>()) {
            if index < array.len() {
                array.remove(index);
            }
        }
        return;
    }
    let next = if let Some(object) = value.as_object_mut() {
        object.get_mut(&path[0])
    } else if let (Some(array), Ok(index)) = (value.as_array_mut(), path[0].parse::<usize>()) {
        array.get_mut(index)
    } else {
        None
    };
    if let Some(next) = next {
        remove_pointer(next, &path[1..]);
    }
}

fn compare_dependencies(
    left: &[Dependency],
    right: &[Dependency],
    details: &mut BTreeMap<String, Vec<String>>,
) {
    let left = left
        .iter()
        .cloned()
        .map(normalize_dependency)
        .map(|dependency| (dependency.id.clone(), dependency))
        .collect::<BTreeMap<_, _>>();
    let right = right
        .iter()
        .cloned()
        .map(normalize_dependency)
        .map(|dependency| (dependency.id.clone(), dependency))
        .collect::<BTreeMap<_, _>>();
    let ids = left
        .keys()
        .chain(right.keys())
        .cloned()
        .collect::<BTreeSet<_>>();
    let changed = ids
        .into_iter()
        .filter(|id| left.get(id) != right.get(id))
        .collect();
    insert_if_changed("dependencies", changed, details);
}

fn normalize_dependency(mut dependency: Dependency) -> Dependency {
    dependency.dependencies.sort();
    dependency
}

fn output_bytes_match(left: &[Artifact], right: &[Artifact]) -> bool {
    let left = left
        .iter()
        .map(|artifact| (artifact.path.as_str(), artifact.sha256.as_str()))
        .collect::<BTreeMap<_, _>>();
    let right = right
        .iter()
        .map(|artifact| (artifact.path.as_str(), artifact.sha256.as_str()))
        .collect::<BTreeMap<_, _>>();
    left == right
}

fn compare_artifacts(
    left: &[Artifact],
    right: &[Artifact],
    details: &mut BTreeMap<String, Vec<String>>,
) {
    let left = left
        .iter()
        .map(|artifact| (artifact.path.as_str(), artifact))
        .collect::<BTreeMap<_, _>>();
    let right = right
        .iter()
        .map(|artifact| (artifact.path.as_str(), artifact))
        .collect::<BTreeMap<_, _>>();
    let paths = left
        .keys()
        .chain(right.keys())
        .copied()
        .collect::<BTreeSet<_>>();
    let changed = paths
        .into_iter()
        .filter(|path| left.get(path) != right.get(path))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    insert_if_changed("artifacts", changed, details);
}

fn insert_if_changed(
    section: &str,
    changed: Vec<String>,
    details: &mut BTreeMap<String, Vec<String>>,
) {
    if !changed.is_empty() {
        details.insert(section.to_owned(), changed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attestation, Dependency, Manifest};
    use serde_json::json;

    fn attestation() -> Attestation {
        Attestation {
            schema_version: 1,
            manifest: Manifest {
                schema_version: 1,
                name: "demo".into(),
                source_files: vec![SourceFile {
                    path: "src/main.rs".into(),
                    sha256: "11".repeat(32),
                    size: 12,
                }],
                environment: BTreeMap::from([("LANG".into(), json!("C.UTF-8"))]),
                environment_allowlist: vec!["LANG".into()],
                toolchain: BTreeMap::from([("rustc".into(), json!("1.80.0"))]),
                dependencies: vec![Dependency {
                    id: "serde".into(),
                    name: "serde".into(),
                    version: "1.0.0".into(),
                    source: "registry".into(),
                    checksum: Some("22".repeat(32)),
                    dependencies: Vec::new(),
                }],
                build_inputs: BTreeMap::from([
                    ("profile".into(), json!("release")),
                    ("timestamp".into(), json!("2026-12-03T10:00:00Z")),
                ]),
                artifacts: vec![Artifact {
                    path: "bin/demo".into(),
                    sha256: "33".repeat(32),
                    size: 4,
                }],
                volatile_fields: vec!["/build_inputs/timestamp".into()],
            },
            manifest_sha256: "44".repeat(32),
            omitted_fields: vec!["/build_inputs/timestamp".into()],
            signature: None,
        }
    }

    #[test]
    fn distinguishes_identical_metadata_and_unexplained_builds() {
        let original = attestation();
        assert_eq!(
            compare(&original, &original).classification,
            Classification::ByteIdentical
        );

        let mut renamed = original.clone();
        renamed.manifest.name = "renamed".into();
        assert_eq!(
            compare(&original, &renamed).classification,
            Classification::MetadataOnly
        );

        let mut changed_output = original.clone();
        changed_output.manifest.artifacts[0].sha256 = "55".repeat(32);
        let report = compare(&original, &changed_output);
        assert_eq!(
            report.classification,
            Classification::UnexplainedBuildDifference
        );
        assert!(!report.same_output_bytes);
    }

    #[test]
    fn excludes_volatile_metadata_from_comparison() {
        let left = attestation();
        let mut right = left.clone();
        right
            .manifest
            .build_inputs
            .insert("timestamp".into(), json!("2026-12-03T10:01:00Z"));
        assert_eq!(
            compare(&left, &right).classification,
            Classification::ByteIdentical
        );
    }

    #[test]
    fn attributes_input_changes_even_when_output_changes() {
        let original = attestation();
        let mut dependency_changed = original.clone();
        dependency_changed.manifest.dependencies[0].version = "1.1.0".into();
        dependency_changed.manifest.artifacts[0].sha256 = "55".repeat(32);
        assert_eq!(
            compare(&original, &dependency_changed).classification,
            Classification::DependencyDivergence
        );

        let mut environment_changed = original.clone();
        environment_changed
            .manifest
            .environment
            .insert("LANG".into(), json!("C"));
        assert_eq!(
            compare(&original, &environment_changed).classification,
            Classification::EnvironmentDivergence
        );

        let mut allowlist_changed = original.clone();
        allowlist_changed.manifest.environment_allowlist.clear();
        assert_eq!(
            compare(&original, &allowlist_changed).classification,
            Classification::EnvironmentDivergence
        );

        let mut toolchain_changed = original.clone();
        toolchain_changed
            .manifest
            .toolchain
            .insert("rustc".into(), json!("1.81.0"));
        assert_eq!(
            compare(&original, &toolchain_changed).classification,
            Classification::SectionDivergence
        );
    }

    #[test]
    fn treats_record_order_as_nonsemantic_and_reports_omission_changes() {
        let mut first = attestation();
        first.manifest.source_files.push(SourceFile {
            path: "src/lib.rs".into(),
            sha256: "66".repeat(32),
            size: 20,
        });
        let mut second = first.clone();
        second.manifest.source_files.reverse();
        second.manifest.dependencies.reverse();
        assert_eq!(
            compare(&first, &second).classification,
            Classification::ByteIdentical
        );

        let mut changed = attestation();
        changed.omitted_fields.push("build_time".into());
        let report = compare(&attestation(), &changed);
        assert_eq!(report.classification, Classification::SectionDivergence);
        assert!(report.changed_sections.contains(&"omissions".into()));
    }
}
