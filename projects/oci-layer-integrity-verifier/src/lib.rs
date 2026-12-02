use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

pub const OCI_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
pub const OCI_LAYER: &str = "application/vnd.oci.image.layer.v1.tar";
pub const OCI_GZIP_LAYER: &str = "application/vnd.oci.image.layer.v1.tar+gzip";

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_manifest_bytes: u64,
    pub max_compressed_bytes: u64,
    pub max_expanded_bytes: u64,
    pub max_entries: usize,
    pub max_path_bytes: usize,
    pub max_compression_ratio: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_manifest_bytes: 4 << 20,
            max_compressed_bytes: 2 << 30,
            max_expanded_bytes: 8 << 30,
            max_entries: 200_000,
            max_path_bytes: 4096,
            max_compression_ratio: 1000,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Policy {
    pub max_layer_expanded_bytes: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Descriptor {
    media_type: String,
    digest: String,
    size: u64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    schema_version: u32,
    manifests: Vec<Descriptor>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    schema_version: u32,
    #[serde(default)]
    media_type: String,
    config: Descriptor,
    layers: Vec<Descriptor>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Layout {
    image_layout_version: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub kind: String,
    pub path: String,
    pub layer: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_layer: Option<usize>,
    pub message: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct LayerSummary {
    pub index: usize,
    pub digest: String,
    pub additions: Vec<String>,
    pub removals: Vec<String>,
    pub size_delta: i64,
    pub expanded_bytes: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub manifest_digest: String,
    pub layers: Vec<LayerSummary>,
    pub findings: Vec<Finding>,
    pub final_files: usize,
    pub final_bytes: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Regular,
    Symlink,
    Directory,
    Other,
}

#[derive(Clone)]
struct Entry {
    layer: usize,
    size: u64,
    kind: EntryKind,
}

pub fn audit(layout_dir: &Path, limits: &Limits) -> Result<Report, String> {
    audit_with_policy(layout_dir, limits, &Policy::default())
}

pub fn audit_with_policy(
    layout_dir: &Path,
    limits: &Limits,
    policy: &Policy,
) -> Result<Report, String> {
    let layout: Layout = read_json(&layout_dir.join("oci-layout"), limits.max_manifest_bytes)?;
    if layout.image_layout_version != "1.0.0" {
        return Err("unsupported OCI image layout version".into());
    }
    let index: Index = read_json(&layout_dir.join("index.json"), limits.max_manifest_bytes)?;
    if index.schema_version != 2 || index.manifests.is_empty() {
        return Err("index.json requires schemaVersion 2 and a manifest".into());
    }
    let md = &index.manifests[0];
    if !md.media_type.is_empty() && md.media_type != OCI_MANIFEST {
        return Err("unsupported manifest media type".into());
    }
    let manifest_bytes = read_blob(layout_dir, md, limits.max_manifest_bytes)?;
    let manifest: Manifest =
        serde_json::from_slice(&manifest_bytes).map_err(|e| format!("manifest JSON: {e}"))?;
    if manifest.schema_version != 2
        || (!manifest.media_type.is_empty() && manifest.media_type != OCI_MANIFEST)
    {
        return Err("manifest requires schemaVersion 2 and a supported media type".into());
    }
    if !manifest.config.media_type.is_empty()
        && manifest.config.media_type != "application/vnd.oci.image.config.v1+json"
    {
        return Err("unsupported image config media type".into());
    }
    let config_bytes = read_blob(layout_dir, &manifest.config, limits.max_manifest_bytes)?;
    let config: serde_json::Value =
        serde_json::from_slice(&config_bytes).map_err(|e| format!("config JSON: {e}"))?;
    if !config.is_object() {
        return Err("config JSON must be an object".into());
    }
    let mut state = BTreeMap::<String, Entry>::new();
    let mut layers = Vec::new();
    let mut findings = Vec::new();
    let mut compressed_total = 0u64;
    let mut expanded_total = 0u64;
    let mut entry_total = 0usize;
    for (layer_no, desc) in manifest.layers.iter().enumerate() {
        compressed_total = compressed_total.saturating_add(desc.size);
        if compressed_total > limits.max_compressed_bytes {
            return Err(format!(
                "layer {layer_no}: total compressed layer bytes exceed configured limit"
            ));
        }
        if desc.media_type != OCI_LAYER && desc.media_type != OCI_GZIP_LAYER {
            return Err(format!(
                "layer {layer_no}: unsupported media type {}",
                desc.media_type
            ));
        }
        let blob = read_blob(layout_dir, desc, limits.max_compressed_bytes)?;
        let reader: Box<dyn Read + '_> = if desc.media_type == OCI_GZIP_LAYER {
            Box::new(GzDecoder::new(blob.as_slice()))
        } else {
            Box::new(blob.as_slice())
        };
        let ratio_limit = (blob.len() as u64).saturating_mul(limits.max_compression_ratio);
        let remaining_expansion = limits.max_expanded_bytes.saturating_sub(expanded_total);
        let ratio_is_tighter = ratio_limit < remaining_expansion;
        let mut bounded = BoundedReader {
            inner: reader,
            count: 0,
            limit: ratio_limit.min(remaining_expansion),
            limit_message: if ratio_is_tighter {
                "compression ratio exceeds configured limit"
            } else {
                "total expanded layer bytes exceed configured limit"
            },
        };
        let before: u64 = state
            .values()
            .fold(0u64, |total, e| total.saturating_add(e.size));
        let mut layer_entries = BTreeMap::<String, Entry>::new();
        let mut whiteouts = BTreeSet::new();
        let mut opaque = BTreeSet::new();
        let mut archive = tar::Archive::new(&mut bounded);
        let entries = archive
            .entries()
            .map_err(|e| format!("layer {layer_no}: malformed tar: {e}"))?;
        for item in entries {
            if entry_total >= limits.max_entries {
                return Err(format!("layer {layer_no}: entry count limit exceeded"));
            }
            entry_total += 1;
            let mut item =
                item.map_err(|e| format!("layer {layer_no}: malformed tar entry: {e}"))?;
            let raw_bytes = item.path_bytes();
            let raw = std::str::from_utf8(&raw_bytes)
                .map_err(|e| format!("layer {layer_no}: member path is not UTF-8: {e}"))?
                .to_owned();
            if raw.len() > limits.max_path_bytes {
                return Err(format!(
                    "layer {layer_no}: path length limit exceeded: {raw}"
                ));
            }
            let path = normalize_path(&raw)
                .ok_or_else(|| format!("layer {layer_no}: unsafe archive path {raw:?}"))?;
            let kind = item.header().entry_type();
            let basename = path.rsplit('/').next().unwrap_or(&path);
            if basename.starts_with(".wh.") {
                if item.size() != 0 || !kind.is_file() {
                    return Err(format!("layer {layer_no}: malformed whiteout {path}"));
                }
                let parent = path.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
                if basename == ".wh..wh..opq" {
                    opaque.insert(parent.to_string());
                } else {
                    let target = basename.strip_prefix(".wh.").unwrap_or("");
                    if target.is_empty()
                        || target == "."
                        || target == ".."
                        || target.starts_with(".wh.")
                    {
                        return Err(format!(
                            "layer {layer_no}: malformed whiteout target in {path}"
                        ));
                    }
                    whiteouts.insert(if parent.is_empty() {
                        target.into()
                    } else {
                        format!("{parent}/{target}")
                    });
                }
                continue;
            }
            let entry_kind = if kind.is_dir() {
                EntryKind::Directory
            } else if kind.is_file() {
                EntryKind::Regular
            } else if kind.is_symlink() {
                EntryKind::Symlink
            } else {
                EntryKind::Other
            };
            let size = if entry_kind == EntryKind::Regular {
                item.size()
            } else {
                0
            };
            io::copy(&mut item, &mut io::sink())
                .map_err(|e| format!("layer {layer_no}: reading {path}: {e}"))?;
            if layer_entries.contains_key(&path) {
                findings.push(Finding {
                    kind: "duplicate_path".into(),
                    path: path.clone(),
                    layer: layer_no,
                    previous_layer: Some(layer_no),
                    message: "multiple archive entries normalize to the same path".into(),
                });
            }
            layer_entries.insert(
                path,
                Entry {
                    layer: layer_no,
                    size,
                    kind: entry_kind,
                },
            );
        }
        io::copy(&mut bounded, &mut io::sink())
            .map_err(|e| format!("layer {layer_no}: expanded stream: {e}"))?;
        let expanded = bounded.count;
        expanded_total = expanded_total.saturating_add(expanded);
        let mut removals = BTreeSet::new();
        for path in state.keys() {
            if whiteouts
                .iter()
                .any(|target| path == target || path.starts_with(&format!("{target}/")))
                || opaque
                    .iter()
                    .any(|dir| dir.is_empty() || path.starts_with(&format!("{dir}/")))
            {
                removals.insert(path.clone());
            }
        }
        for path in &removals {
            state.remove(path);
        }
        let old_paths: BTreeSet<String> = state.keys().cloned().collect();
        let mut additions = Vec::new();
        for (path, entry) in &layer_entries {
            if let Some(old) = state.get(path) {
                findings.push(Finding {
                    kind: "path_collision".into(),
                    path: path.clone(),
                    layer: layer_no,
                    previous_layer: Some(old.layer),
                    message: "path replaces an entry from a lower layer".into(),
                });
            }
            for (prior_path, prior) in &state {
                let path_descends_from_prior = path.starts_with(&format!("{prior_path}/"))
                    && prior.kind != EntryKind::Directory;
                let prior_descends_from_path = prior_path.starts_with(&format!("{path}/"))
                    && entry.kind != EntryKind::Directory;
                if path_descends_from_prior || prior_descends_from_path {
                    findings.push(Finding {
                        kind: if prior.kind == EntryKind::Symlink
                            || entry.kind == EntryKind::Symlink
                        {
                            "symlink_conflict".into()
                        } else {
                            "path_conflict".into()
                        },
                        path: path.clone(),
                        layer: layer_no,
                        previous_layer: Some(prior.layer),
                        message: format!("path has a file/directory conflict through {prior_path}"),
                    });
                }
            }
            if !old_paths.contains(path) {
                additions.push(path.clone());
            }
            state.insert(path.clone(), entry.clone());
        }
        let after: u64 = state
            .values()
            .fold(0u64, |total, e| total.saturating_add(e.size));
        let delta = after as i128 - before as i128;
        if let Some(maximum) = policy.max_layer_expanded_bytes {
            if expanded > maximum {
                findings.push(Finding {
                    kind: "suspicious_layer_growth".into(),
                    path: String::new(),
                    layer: layer_no,
                    previous_layer: None,
                    message: format!(
                        "expanded layer size {expanded} exceeds configured policy threshold {maximum}"
                    ),
                });
            }
        }
        layers.push(LayerSummary {
            index: layer_no,
            digest: desc.digest.clone(),
            additions,
            removals: removals.into_iter().collect(),
            size_delta: delta.clamp(i64::MIN as i128, i64::MAX as i128) as i64,
            expanded_bytes: expanded,
        });
    }
    findings.sort_by(|a, b| (&a.layer, &a.path, &a.kind).cmp(&(&b.layer, &b.path, &b.kind)));
    let final_files = state
        .values()
        .filter(|entry| entry.kind != EntryKind::Directory)
        .count();
    let final_bytes = state
        .values()
        .fold(0u64, |total, e| total.saturating_add(e.size));
    Ok(Report {
        manifest_digest: md.digest.clone(),
        layers,
        findings,
        final_files,
        final_bytes,
    })
}

struct BoundedReader<'a> {
    inner: Box<dyn Read + 'a>,
    count: u64,
    limit: u64,
    limit_message: &'static str,
}
impl Read for BoundedReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let allowance = self.limit.saturating_sub(self.count).min(out.len() as u64) as usize;
        if allowance == 0 {
            let mut probe = [0u8; 1];
            return match self.inner.read(&mut probe)? {
                0 => Ok(0),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    self.limit_message,
                )),
            };
        }
        let n = self.inner.read(&mut out[..allowance])?;
        self.count += n as u64;
        if self.count > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                self.limit_message,
            ));
        }
        Ok(n)
    }
}

fn normalize_path(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.starts_with('/') || raw.contains('\0') {
        return None;
    }
    let mut parts = Vec::new();
    for component in Path::new(raw).components() {
        match component {
            Component::Normal(v) => parts.push(v.to_str()?),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path, max: u64) -> Result<T, String> {
    let data = read_limited(
        File::open(path).map_err(|e| format!("{}: {e}", path.display()))?,
        max,
    )?;
    serde_json::from_slice(&data).map_err(|e| format!("{}: {e}", path.display()))
}
fn read_blob(root: &Path, d: &Descriptor, max: u64) -> Result<Vec<u8>, String> {
    if d.size > max {
        return Err(format!("blob {} exceeds configured size limit", d.digest));
    }
    let path = blob_path(root, &d.digest)?;
    let file = File::open(&path).map_err(|e| format!("blob {}: {e}", d.digest))?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() != d.size {
        return Err(format!("blob {} size mismatch", d.digest));
    }
    let data = read_limited(file, max)?;
    let actual = format!("sha256:{:x}", Sha256::digest(&data));
    if actual != d.digest {
        return Err(format!("blob digest mismatch for {}", d.digest));
    }
    Ok(data)
}
fn read_limited(r: impl Read, max: u64) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    let mut limited = r.take(max.saturating_add(1));
    limited
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() as u64 > max {
        return Err(format!("input exceeds configured limit of {max} bytes"));
    }
    Ok(data)
}
fn blob_path(root: &Path, digest: &str) -> Result<PathBuf, String> {
    let hex = digest
        .strip_prefix("sha256:")
        .ok_or_else(|| format!("unsupported digest {digest}"))?;
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("invalid digest {digest}"));
    }
    Ok(root.join("blobs/sha256").join(hex))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_paths_normalize_without_allowing_traversal() {
        assert_eq!(normalize_path("./a//b/"), Some("a/b".into()));
        assert_eq!(normalize_path("a/../b"), None);
        assert_eq!(normalize_path("/absolute"), None);
    }

    #[test]
    fn committed_fixture_is_repeatable_and_applies_whiteouts() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/oci");
        let first = audit(&root, &Limits::default()).unwrap();
        let second = audit(&root, &Limits::default()).unwrap();
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        assert_eq!(
            first.layers[1].removals,
            vec!["dir/lower.txt", "old.txt", "tree/lower.txt"]
        );
        assert_eq!(first.final_files, 6);
        assert!(first.layers[1].additions.contains(&"tree/new.txt".into()));
        assert!(first
            .findings
            .iter()
            .any(|f| f.kind == "path_collision" && f.path == "shared.txt"));
        assert!(first
            .findings
            .iter()
            .any(|f| f.kind == "symlink_conflict" && f.path == "alias/child.txt"));
        assert!(first.findings.iter().any(|f| {
            f.kind == "path_collision" && f.path == "new.txt" && f.previous_layer == Some(1)
        }));
    }
    #[test]
    fn expansion_limit_fails_with_layer_context() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/oci");
        let limits = Limits {
            max_expanded_bytes: 32,
            ..Limits::default()
        };
        let error = audit(&root, &limits).unwrap_err();
        assert!(error.contains("layer 0") && error.contains("expanded"));
    }
    #[test]
    fn committed_malformed_archive_is_rejected() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/malformed");
        let error = audit(&root, &Limits::default()).unwrap_err();
        assert!(error.contains("layer 0"));
    }

    #[test]
    fn committed_malformed_whiteout_is_rejected() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/malformed-whiteout");
        let error = audit(&root, &Limits::default()).unwrap_err();
        assert!(error.contains("malformed whiteout"));
    }

    #[test]
    fn growth_policy_creates_a_finding_for_nonzero_exit_mode() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/oci");
        let report = audit_with_policy(
            &root,
            &Limits::default(),
            &Policy {
                max_layer_expanded_bytes: Some(0),
            },
        )
        .unwrap();
        assert!(report
            .findings
            .iter()
            .any(|finding| finding.kind == "suspicious_layer_growth"));
    }

    #[test]
    fn compression_ratio_limit_has_layer_context() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/oci");
        let limits = Limits {
            max_compression_ratio: 1,
            ..Limits::default()
        };
        let error = audit(&root, &limits).unwrap_err();
        assert!(error.contains("layer 0") && error.contains("compression ratio"));
    }

    #[test]
    fn bounded_reader_accepts_exact_limit_and_rejects_next_byte() {
        let mut exact = BoundedReader {
            inner: Box::new(&b"abc"[..]),
            count: 0,
            limit: 3,
            limit_message: "limit exceeded",
        };
        let mut bytes = Vec::new();
        exact.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"abc");

        let mut over = BoundedReader {
            inner: Box::new(&b"abcd"[..]),
            count: 0,
            limit: 3,
            limit_message: "limit exceeded",
        };
        assert_eq!(over.read(&mut [0; 3]).unwrap(), 3);
        assert!(over
            .read(&mut [0; 1])
            .unwrap_err()
            .to_string()
            .contains("limit exceeded"));
    }
}
