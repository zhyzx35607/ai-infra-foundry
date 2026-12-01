use flate2::read::GzDecoder;
use serde::Serialize;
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
}

pub fn analyze_manifest(
    manifest: &[u8],
    blobs: &BTreeMap<String, Vec<u8>>,
    limits: &Limits,
) -> Result<Report, AnalyzeError> {
    let manifest: OciManifest = serde_json::from_slice(manifest)
        .map_err(|e| AnalyzeError::InvalidManifest(e.to_string()))?;
    analyze_layers(
        manifest.layers.iter().map(|d| {
            blobs
                .get(&d.digest)
                .map(Vec::as_slice)
                .ok_or_else(|| AnalyzeError::InvalidManifest(format!("missing blob {}", d.digest)))
        }),
        limits,
    )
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
                    files.remove(&victim);
                    changes.push(Change {
                        path: victim,
                        kind: ChangeKind::Whiteout,
                        size: 0,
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
        let wasteful_bytes = introduced
            .iter()
            .filter_map(|path| files.get(path))
            .filter(|file| file.layer != index)
            .map(|file| file.size)
            .sum();
        reports.push(LayerReport {
            index,
            compressed_bytes: bytes.len() as u64,
            expanded_bytes: expanded.len() as u64,
            entries: seen.len(),
            changes,
            duplicate_paths: duplicates.into_iter().collect(),
            wasteful_bytes,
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
}
