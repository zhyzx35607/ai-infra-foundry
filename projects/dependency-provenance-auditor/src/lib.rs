use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_PACKAGES: usize = 100_000;
pub const MAX_TEXT_BYTES: usize = 4096;
pub const MAX_PATH_BYTES: usize = 1024;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockGraph {
    pub schema_version: u32,
    pub roots: Vec<String>,
    pub packages: Vec<Package>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub id: String,
    pub source: String,
    pub digest: String,
    pub dependencies: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvenanceFile {
    pub schema_version: u32,
    pub records: Vec<ProvenanceRecord>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvenanceRecord {
    pub package_id: String,
    pub source: String,
    pub artifact_digest: String,
    pub artifact_path: String,
    pub attestation_id: String,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub package_id: String,
    pub detail: String,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub valid: bool,
    pub findings: Vec<Finding>,
}

pub fn parse_and_audit(graph_bytes: &[u8], provenance_bytes: &[u8]) -> Result<Report, String> {
    if graph_bytes.len() > MAX_INPUT_BYTES || provenance_bytes.len() > MAX_INPUT_BYTES {
        return Err("input exceeds 16 MiB limit".into());
    }
    let graph: LockGraph =
        serde_json::from_slice(graph_bytes).map_err(|e| format!("invalid lock graph: {e}"))?;
    let provenance: ProvenanceFile = serde_json::from_slice(provenance_bytes)
        .map_err(|e| format!("invalid provenance file: {e}"))?;
    audit(graph, provenance)
}

fn valid_digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_text(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_TEXT_BYTES && !s.chars().any(char::is_control)
}

fn valid_path(s: &str) -> bool {
    if s.is_empty()
        || s.len() > MAX_PATH_BYTES
        || s.starts_with('/')
        || s.starts_with('\\')
        || s.contains('\\')
    {
        return false;
    }
    s.split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn audit(graph: LockGraph, provenance: ProvenanceFile) -> Result<Report, String> {
    if graph.schema_version != 1 || provenance.schema_version != 1 {
        return Err("unsupported schema_version (expected 1)".into());
    }
    if graph.packages.len() > MAX_PACKAGES || provenance.records.len() > MAX_PACKAGES {
        return Err("record count exceeds 100000 limit".into());
    }
    let mut findings = Vec::new();
    let mut packages = BTreeMap::new();
    for package in graph.packages {
        if !valid_text(&package.id)
            || !valid_text(&package.source)
            || !valid_digest(&package.digest)
        {
            return Err(format!("invalid package fields for {}", package.id));
        }
        if packages.insert(package.id.clone(), package).is_some() {
            return Err("duplicate package id in lock graph".into());
        }
    }
    let mut roots = BTreeSet::new();
    for root in graph.roots {
        if !roots.insert(root.clone()) {
            return Err("duplicate root package id".into());
        }
        if !packages.contains_key(&root) {
            findings.push(Finding {
                code: "LOCK_ROOT_MISSING".into(),
                package_id: root,
                detail: "root is absent from package graph".into(),
            });
        }
    }
    for (id, package) in &packages {
        let mut deps = BTreeSet::new();
        for dep in &package.dependencies {
            if !deps.insert(dep) {
                return Err(format!("duplicate dependency edge for {id}"));
            }
            if !packages.contains_key(dep) {
                findings.push(Finding {
                    code: "LOCK_DEPENDENCY_MISSING".into(),
                    package_id: id.clone(),
                    detail: format!("dependency {dep} is absent from package graph"),
                });
            }
        }
    }
    let mut records = BTreeMap::<String, Vec<ProvenanceRecord>>::new();
    for record in provenance.records {
        if !valid_text(&record.package_id)
            || !valid_text(&record.source)
            || !valid_text(&record.attestation_id)
            || !valid_digest(&record.artifact_digest)
            || !valid_path(&record.artifact_path)
        {
            return Err(format!(
                "invalid provenance record for {}",
                record.package_id
            ));
        }
        records
            .entry(record.package_id.clone())
            .or_default()
            .push(record);
    }
    for (id, package) in &packages {
        match records.remove(id) {
            None => findings.push(Finding {
                code: "PROVENANCE_MISSING".into(),
                package_id: id.clone(),
                detail: "no provenance record references this package".into(),
            }),
            Some(found) => {
                if found.len() > 1 {
                    findings.push(Finding {
                        code: "PROVENANCE_CONFLICT".into(),
                        package_id: id.clone(),
                        detail: "multiple provenance records reference this package".into(),
                    });
                }
                for record in found {
                    if record.source != package.source {
                        findings.push(Finding {
                            code: "SOURCE_MISMATCH".into(),
                            package_id: id.clone(),
                            detail: format!(
                                "lock source {:?} differs from provenance source {:?}",
                                package.source, record.source
                            ),
                        });
                    }
                    if record.artifact_digest != package.digest {
                        findings.push(Finding {
                            code: "DIGEST_MISMATCH".into(),
                            package_id: id.clone(),
                            detail: format!(
                                "lock digest {} differs from artifact digest {}",
                                package.digest, record.artifact_digest
                            ),
                        });
                    }
                }
            }
        }
    }
    for (id, unused) in records {
        for _ in unused {
            findings.push(Finding {
                code: "PROVENANCE_UNREFERENCED".into(),
                package_id: id.clone(),
                detail: "provenance record references no locked package".into(),
            });
        }
    }
    findings.sort_by(|a, b| {
        (&a.package_id, &a.code, &a.detail).cmp(&(&b.package_id, &b.code, &b.detail))
    });
    Ok(Report {
        schema_version: 1,
        valid: findings.is_empty(),
        findings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const D1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const D2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn audit_json(graph: &str, records: &str) -> Report {
        parse_and_audit(graph.as_bytes(), records.as_bytes()).unwrap()
    }

    #[test]
    fn valid_transitive_chain_and_stable_policy_findings() {
        let graph = format!(
            r#"{{"schema_version":1,"roots":["a"],"packages":[{{"id":"a","source":"registry:one","digest":"{D1}","dependencies":["b"]}},{{"id":"b","source":"git:repo#rev","digest":"{D2}","dependencies":[]}}]}}"#
        );
        let valid = format!(
            r#"{{"schema_version":1,"records":[{{"package_id":"a","source":"registry:one","artifact_digest":"{D1}","artifact_path":"store/a","attestation_id":"att-a"}},{{"package_id":"b","source":"git:repo#rev","artifact_digest":"{D2}","artifact_path":"store/b","attestation_id":"att-b"}}]}}"#
        );
        assert!(audit_json(&graph, &valid).valid);
        let bad = format!(
            r#"{{"schema_version":1,"records":[{{"package_id":"a","source":"registry:other","artifact_digest":"{D2}","artifact_path":"store/a","attestation_id":"att-a"}},{{"package_id":"unused","source":"registry:x","artifact_digest":"{D1}","artifact_path":"store/x","attestation_id":"att-x"}}]}}"#
        );
        let report = audit_json(&graph, &bad);
        let codes: Vec<_> = report
            .findings
            .iter()
            .map(|f| (f.package_id.as_str(), f.code.as_str()))
            .collect();
        assert_eq!(
            codes,
            vec![
                ("a", "DIGEST_MISMATCH"),
                ("a", "SOURCE_MISMATCH"),
                ("b", "PROVENANCE_MISSING"),
                ("unused", "PROVENANCE_UNREFERENCED")
            ]
        );
    }

    #[test]
    fn rejects_traversal_and_unknown_schema_fields() {
        let graph = format!(r#"{{"schema_version":1,"roots":[],"packages":[]}}"#);
        let records = format!(
            r#"{{"schema_version":1,"records":[{{"package_id":"a","source":"s","artifact_digest":"{D1}","artifact_path":"../x","attestation_id":"att"}}]}}"#
        );
        assert!(parse_and_audit(graph.as_bytes(), records.as_bytes()).is_err());
        assert!(serde_json::from_str::<LockGraph>(
            r#"{"schema_version":1,"roots":[],"packages":[],"extra":true}"#
        )
        .is_err());
    }
}
