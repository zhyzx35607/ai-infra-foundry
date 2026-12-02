use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

const MAX_MOUNTS: usize = 256;
const MAX_PATH_BYTES: usize = 4096;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub mounts: Vec<MountDecl>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MountDecl {
    pub source: String,
    pub target: String,
    #[serde(default = "default_mode")]
    pub mode: MountMode,
    #[serde(default)]
    pub propagation: Propagation,
}

fn default_mode() -> MountMode { MountMode::ReadOnly }

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MountMode { ReadOnly, ReadWrite }

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Propagation { #[default] Private, Slave, Shared, Unbindable }

#[derive(Debug, Serialize)]
pub struct Report {
    pub effective_mounts: Vec<EffectiveMount>,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Serialize)]
pub struct EffectiveMount {
    pub declaration: usize,
    pub source: String,
    pub target: String,
    pub mode: MountMode,
    pub propagation: Propagation,
    pub shadows: Vec<usize>,
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub kind: String,
    pub severity: String,
    pub message: String,
    pub evidence: Vec<String>,
    pub declarations: Vec<usize>,
}

pub fn plan(manifest: Manifest) -> Result<Report, String> {
    if manifest.mounts.len() > MAX_MOUNTS { return Err(format!("mount count exceeds limit of {MAX_MOUNTS}")); }
    let mut normalized = Vec::with_capacity(manifest.mounts.len());
    let mut targets = BTreeSet::new();
    for (idx, mount) in manifest.mounts.iter().enumerate() {
        let source = normalize(&mount.source, false).map_err(|e| format!("mount {idx} source: {e}"))?;
        let target = normalize(&mount.target, true).map_err(|e| format!("mount {idx} target: {e}"))?;
        if !targets.insert(target.clone()) {
            return Err(format!("ambiguous mount ordering: duplicate normalized target {target:?}"));
        }
        normalized.push((source, target));
    }

    let mut effective = Vec::with_capacity(manifest.mounts.len());
    let mut findings = Vec::new();
    for (idx, mount) in manifest.mounts.iter().enumerate() {
        let (source, target) = &normalized[idx];
        let shadows: Vec<usize> = (idx + 1..manifest.mounts.len())
            .filter(|later| is_within(&normalized[*later].1, target))
            .collect();
        effective.push(EffectiveMount { declaration: idx, source: source.clone(), target: target.clone(), mode: mount.mode, propagation: mount.propagation, shadows: shadows.clone() });
        if !shadows.is_empty() {
            findings.push(Finding { kind: "shadowed_mount".into(), severity: "warning".into(), message: format!("mount at {target} is shadowed at descendant targets by later declarations"), evidence: std::iter::once(target.clone()).chain(shadows.iter().map(|n| normalized[*n].1.clone())).collect(), declarations: std::iter::once(idx).chain(shadows).collect() });
        }
        if mount.mode == MountMode::ReadWrite {
            findings.push(Finding { kind: "writable_host_mount".into(), severity: "high".into(), message: format!("host path {source} is writable in the container at {target}"), evidence: vec![source.clone(), target.clone()], declarations: vec![idx] });
            if let Some(sensitive) = sensitive_overlap(source) {
                findings.push(Finding { kind: "sensitive_path_overlap".into(), severity: "critical".into(), message: format!("writable host mount overlaps sensitive path {sensitive}"), evidence: vec![source.clone(), sensitive.into(), target.clone()], declarations: vec![idx] });
            }
        }
        if matches!(mount.propagation, Propagation::Shared | Propagation::Slave) {
            findings.push(Finding { kind: "propagation_risk".into(), severity: if mount.propagation == Propagation::Shared { "high" } else { "medium" }.into(), message: format!("{:?} propagation can carry mount events across the boundary", mount.propagation).to_lowercase(), evidence: vec![source.clone(), target.clone()], declarations: vec![idx] });
        }
    }
    Ok(Report { effective_mounts: effective, findings })
}

fn normalize(value: &str, absolute: bool) -> Result<String, String> {
    if value.is_empty() || value.len() > MAX_PATH_BYTES { return Err("path is empty or exceeds length limit".into()); }
    if value.contains('\0') { return Err("path contains a NUL byte".into()); }
    if !value.starts_with('/') { return Err(if absolute { "target must be absolute" } else { "source must be absolute" }.into()); }
    let mut parts = Vec::new();
    for part in Path::new(value).components() {
        use std::path::Component;
        match part {
            Component::RootDir | Component::CurDir => (),
            Component::Normal(p) => parts.push(p.to_str().ok_or("path is not valid UTF-8")?.to_owned()),
            Component::ParentDir => {
                if parts.pop().is_none() { return Err("path traversal escapes filesystem root".into()); }
            }
            Component::Prefix(_) => return Err("platform path prefixes are unsupported".into()),
        }
    }
    let result = format!("/{}", parts.join("/"));
    Ok(if result == "/" { result } else { result.trim_end_matches('/').to_owned() })
}

fn is_within(candidate: &str, parent: &str) -> bool {
    parent == "/" || candidate == parent || candidate.strip_prefix(parent).is_some_and(|tail| tail.starts_with('/'))
}

fn sensitive_overlap(source: &str) -> Option<&'static str> {
    ["/etc", "/root", "/home", "/var/run", "/run", "/proc", "/sys", "/dev"]
        .into_iter().find(|path| is_within(source, path) || is_within(path, source))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_shadowing_and_sensitive_write_are_reported() {
        let manifest = Manifest { mounts: vec![
            MountDecl { source: "/etc/../etc/ssh".into(), target: "/app/./data".into(), mode: MountMode::ReadWrite, propagation: Propagation::Private },
            MountDecl { source: "/etc/../etc/ssh".into(), target: "/app/data/ssh".into(), mode: MountMode::ReadOnly, propagation: Propagation::Private },
        ] };
        let report = plan(manifest).unwrap();
        assert_eq!(report.effective_mounts[0].target, "/app/data");
        assert_eq!(report.effective_mounts[0].shadows, vec![1]);
        assert!(report.findings.iter().any(|finding| finding.kind == "shadowed_mount"));
        assert!(report.findings.iter().any(|finding| finding.kind == "sensitive_path_overlap"));
    }

    #[test]
    fn rejects_traversal_and_duplicate_normalized_targets() {
        assert!(normalize("../../secret", true).unwrap_err().contains("absolute"));
        assert!(normalize("/../../secret", true).unwrap_err().contains("traversal"));
        let manifest = Manifest { mounts: vec![
            MountDecl { source: "/a".into(), target: "/x/./y".into(), mode: MountMode::ReadOnly, propagation: Propagation::Private },
            MountDecl { source: "/b".into(), target: "/x/y".into(), mode: MountMode::ReadOnly, propagation: Propagation::Private },
        ] };
        assert!(plan(manifest).unwrap_err().contains("ambiguous"));
    }
}
