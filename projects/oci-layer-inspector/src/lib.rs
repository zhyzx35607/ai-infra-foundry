use flate2::read::GzDecoder;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Cursor, Read},
};

#[derive(Clone, Debug)]
pub struct Limits {
    pub compressed_bytes: u64,
    pub expanded_bytes: u64,
    pub entries: usize,
    pub path_bytes: usize,
    pub nesting: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            compressed_bytes: 64 * 1024 * 1024,
            expanded_bytes: 512 * 1024 * 1024,
            entries: 100_000,
            path_bytes: 4096,
            nesting: 128,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AnalyzeError {
    CompressedLimit,
    ExpandedLimit,
    EntryLimit,
    PathLimit,
    NestingLimit,
    InvalidArchive(String),
    InvalidManifest(String),
}
impl std::fmt::Display for AnalyzeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for AnalyzeError {}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Add,
    Replace,
    Delete,
    Whiteout,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub kind: ChangeKind,
    pub size: u64,
    pub layer: usize,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct FileState {
    pub path: String,
    pub size: u64,
    pub layer: usize,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct LayerReport {
    pub index: usize,
    pub compressed_bytes: u64,
    pub expanded_bytes: u64,
    pub entries: usize,
    pub changes: Vec<Change>,
    pub duplicate_paths: Vec<String>,
    pub wasteful_bytes: u64,
    pub added_bytes: u64,
    pub replaced_bytes: u64,
    pub removed_bytes: u64,
    pub retained_bytes: u64,
    pub largest_file: Option<FileState>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub schema_version: u32,
    pub layers: Vec<LayerReport>,
    pub effective_files: Vec<FileState>,
    pub effective_bytes: u64,
}

#[derive(serde::Deserialize)]
struct OciManifest {
    layers: Vec<Descriptor>,
}
#[derive(serde::Deserialize)]
struct Descriptor {
    digest: String,
    size: Option<u64>,
}

pub fn analyze_manifest(
    manifest: &[u8],
    blobs: &BTreeMap<String, Vec<u8>>,
    limits: &Limits,
) -> Result<Report, AnalyzeError> {
    if manifest.len() > 4 * 1024 * 1024 {
        return Err(AnalyzeError::InvalidManifest(
            "manifest exceeds 4 MiB limit".into(),
        ));
    }
    let manifest: OciManifest = serde_json::from_slice(manifest)
        .map_err(|e| AnalyzeError::InvalidManifest(e.to_string()))?;
    if manifest.layers.len() > limits.entries {
        return Err(AnalyzeError::EntryLimit);
    }
    let mut verified = Vec::with_capacity(manifest.layers.len());
    for descriptor in &manifest.layers {
        let bytes = blobs.get(&descriptor.digest).ok_or_else(|| {
            AnalyzeError::InvalidManifest(format!("missing blob {}", descriptor.digest))
        })?;
        if descriptor
            .size
            .is_some_and(|size| size != bytes.len() as u64)
        {
            return Err(AnalyzeError::InvalidManifest(format!(
                "size mismatch for {}",
                descriptor.digest
            )));
        }
        let actual = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
        if actual != descriptor.digest {
            return Err(AnalyzeError::InvalidManifest(format!(
                "digest mismatch for {}",
                descriptor.digest
            )));
        }
        verified.push(bytes.as_slice());
    }
    analyze_layers(verified.into_iter().map(Ok), limits)
}

pub fn analyze_layers<'a>(
    layers: impl IntoIterator<Item = Result<&'a [u8], AnalyzeError>>,
    limits: &Limits,
) -> Result<Report, AnalyzeError> {
    let mut files = BTreeMap::<String, FileState>::new();
    let mut reports = Vec::new();
    for (index, layer) in layers.into_iter().enumerate() {
        let bytes = layer?;
        if bytes.len() as u64 > limits.compressed_bytes {
            return Err(AnalyzeError::CompressedLimit);
        }
        let expanded = expand(bytes, limits.expanded_bytes)?;
        let mut archive = tar::Archive::new(Cursor::new(expanded.as_slice()));
        let mut seen = BTreeSet::new();
        let mut duplicates = BTreeSet::new();
        let mut changes = Vec::new();
        let mut introduced = BTreeSet::new();
        let before = files.clone();
        for entry in archive
            .entries()
            .map_err(|e| AnalyzeError::InvalidArchive(e.to_string()))?
        {
            let mut entry = entry.map_err(|e| AnalyzeError::InvalidArchive(e.to_string()))?;
            let raw_path = entry
                .path()
                .map_err(|e| AnalyzeError::InvalidArchive(e.to_string()))?
                .to_string_lossy()
                .into_owned();
            let path = normalize_path(&raw_path)?;
            if path.is_empty() {
                if entry.header().entry_type().is_dir() {
                    continue;
                }
                return Err(AnalyzeError::InvalidArchive("empty file path".into()));
            }
            if raw_path.len() > limits.path_bytes {
                return Err(AnalyzeError::PathLimit);
            }
            let depth = path.split('/').filter(|p| !p.is_empty()).count();
            if depth > limits.nesting {
                return Err(AnalyzeError::NestingLimit);
            }
            if !seen.insert(path.clone()) {
                duplicates.insert(path.clone());
            }
            if seen.len() > limits.entries {
                return Err(AnalyzeError::EntryLimit);
            }
            let size = entry
                .header()
                .size()
                .map_err(|e| AnalyzeError::InvalidArchive(e.to_string()))?;
            let name = path.rsplit('/').next().unwrap_or(&path);
            if name == ".wh..wh..opq" {
                let parent = path.rsplit_once('/').map_or("", |(p, _)| p);
                let victims: Vec<String> = files
                    .keys()
                    .filter(|p| parent.is_empty() || p.starts_with(&format!("{parent}/")))
                    .cloned()
                    .collect();
                for victim in victims {
                    let removed_size = files.remove(&victim).map_or(0, |f| f.size);
                    changes.push(Change {
                        path: victim,
                        kind: ChangeKind::Whiteout,
                        size: removed_size,
                        layer: index,
                    });
                }
                continue;
            }
            if let Some(victim_name) = name.strip_prefix(".wh.") {
                let parent = path.rsplit_once('/').map_or("", |(p, _)| p);
                let victim = if parent.is_empty() {
                    victim_name.to_owned()
                } else {
                    format!("{parent}/{victim_name}")
                };
                let old = files.remove(&victim);
                changes.push(Change {
                    path: victim,
                    kind: ChangeKind::Delete,
                    size: old.map_or(0, |f| f.size),
                    layer: index,
                });
                continue;
            }
            if entry.header().entry_type().is_file() {
                let kind = if files.contains_key(&path) {
                    ChangeKind::Replace
                } else {
                    ChangeKind::Add
                };
                let mut sink = std::io::sink();
                std::io::copy(&mut entry, &mut sink)
                    .map_err(|e| AnalyzeError::InvalidArchive(e.to_string()))?;
                files.insert(
                    path.clone(),
                    FileState {
                        path: path.clone(),
                        size,
                        layer: index,
                    },
                );
                introduced.insert(path.clone());
                changes.push(Change {
                    path,
                    kind,
                    size,
                    layer: index,
                });
            }
        }
        let added_bytes = changes
            .iter()
            .filter(|c| c.kind == ChangeKind::Add)
            .map(|c| c.size)
            .sum();
        let replaced_bytes = changes
            .iter()
            .filter(|c| c.kind == ChangeKind::Replace)
            .map(|c| c.size)
            .sum();
        let removed_bytes = changes
            .iter()
            .filter(|c| matches!(c.kind, ChangeKind::Delete | ChangeKind::Whiteout))
            .map(|c| c.size)
            .sum();
        let retained_bytes = files
            .values()
            .filter(|f| f.layer != index)
            .map(|f| f.size)
            .sum();
        let largest_file = files
            .values()
            .filter(|f| f.layer == index)
            .max_by(|a, b| a.size.cmp(&b.size).then_with(|| b.path.cmp(&a.path)))
            .cloned();
        let wasteful_bytes = before
            .iter()
            .filter_map(|(path, old)| {
                files
                    .get(path)
                    .filter(|new| new.layer == index && new.size < old.size)
                    .map(|_| old.size - files[path].size)
            })
            .sum();
        reports.push(LayerReport {
            index,
            compressed_bytes: bytes.len() as u64,
            expanded_bytes: expanded.len() as u64,
            entries: seen.len(),
            changes,
            duplicate_paths: duplicates.into_iter().collect(),
            wasteful_bytes,
            added_bytes,
            replaced_bytes,
            removed_bytes,
            retained_bytes,
            largest_file,
        });
    }
    let effective_files: Vec<_> = files.into_values().collect();
    let effective_bytes = effective_files.iter().map(|f| f.size).sum();
    Ok(Report {
        schema_version: 1,
        layers: reports,
        effective_files,
        effective_bytes,
    })
}

fn normalize_path(path: &str) -> Result<String, AnalyzeError> {
    if path.starts_with('/') || path.contains('\\') {
        return Err(AnalyzeError::InvalidArchive(
            "absolute or platform-specific path".into(),
        ));
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(AnalyzeError::InvalidArchive("parent traversal path".into())),
            other => parts.push(other),
        }
    }
    Ok(parts.join("/"))
}

fn expand(bytes: &[u8], limit: u64) -> Result<Vec<u8>, AnalyzeError> {
    let mut decoder = GzDecoder::new(bytes);
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = decoder
            .read(&mut chunk)
            .map_err(|e| AnalyzeError::InvalidArchive(e.to_string()))?;
        if n == 0 {
            break;
        }
        if out.len() as u64 + n as u64 > limit {
            return Err(AnalyzeError::ExpandedLimit);
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;

    fn layer(items: &[(&str, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut bytes);
            for (name, contents) in items {
                let mut header = tar::Header::new_gnu();
                header.set_size(contents.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder.append_data(&mut header, *name, *contents).unwrap();
            }
            builder.finish().unwrap();
        }
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&bytes).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn whiteouts_reconstruct_filesystem_and_report_provenance_deterministically() {
        let lower = layer(&[("etc/config", b"old"), ("tmp/keep", b"x")]);
        let upper = layer(&[("etc/config", b"new"), ("tmp/.wh.keep", b"")]);
        let report = analyze_layers(
            [Ok(lower.as_slice()), Ok(upper.as_slice())],
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(
            report.effective_files,
            vec![FileState {
                path: "etc/config".into(),
                size: 3,
                layer: 1
            }]
        );
        assert!(report.layers[1]
            .changes
            .iter()
            .any(|c| c.path == "tmp/keep" && c.kind == ChangeKind::Delete));
        assert_eq!(
            serde_json::to_vec(&report).unwrap(),
            serde_json::to_vec(&report).unwrap()
        );
    }

    #[test]
    fn expansion_is_stopped_at_configured_bound() {
        let bomb = layer(&[("huge", &vec![0; 128 * 1024])]);
        let limits = Limits {
            expanded_bytes: 1024,
            ..Limits::default()
        };
        assert_eq!(
            analyze_layers([Ok(bomb.as_slice())], &limits).unwrap_err(),
            AnalyzeError::ExpandedLimit
        );
    }

    #[test]
    fn manifest_descriptor_digest_and_size_are_verified() {
        let bytes = layer(&[("file", b"data")]);
        let digest = format!("sha256:{}", hex::encode(Sha256::digest(&bytes)));
        let mut blobs = BTreeMap::new();
        blobs.insert(digest.clone(), bytes.clone());
        let manifest = serde_json::json!({"layers":[{"digest":digest,"size":bytes.len()}]});
        assert!(analyze_manifest(
            &serde_json::to_vec(&manifest).unwrap(),
            &blobs,
            &Limits::default()
        )
        .is_ok());
        let bad = serde_json::json!({"layers":[{"digest":digest,"size":bytes.len()+1}]});
        assert!(analyze_manifest(
            &serde_json::to_vec(&bad).unwrap(),
            &blobs,
            &Limits::default()
        )
        .is_err());
    }

    #[test]
    fn path_traversal_is_rejected() {
        assert!(normalize_path("../../etc/passwd").is_err());
        assert!(normalize_path("/etc/passwd").is_err());
    }
}
