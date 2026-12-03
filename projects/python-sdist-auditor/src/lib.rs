use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};
use tar::{Archive, EntryType};

pub const MAX_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 100_000;
pub const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub expected: Vec<String>,
    #[serde(default)]
    pub generated: Vec<String>,
    #[serde(default)]
    pub build_system: Option<BuildSystem>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildSystem {
    #[serde(default)]
    pub requires: Vec<String>,
    pub backend: String,
    #[serde(default)]
    pub backend_path: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct EntryInfo {
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub project: String,
    pub archive: String,
    pub files: BTreeMap<String, EntryInfo>,
    pub missing: Vec<String>,
    pub unexpected: Vec<String>,
    pub metadata_mismatches: Vec<String>,
    pub unsafe_entries: Vec<String>,
    pub duplicate_entries: Vec<String>,
    pub errors: Vec<String>,
}

impl Report {
    pub fn has_drift(&self) -> bool {
        !self.missing.is_empty()
            || !self.unexpected.is_empty()
            || !self.metadata_mismatches.is_empty()
    }
    pub fn has_unsafe(&self) -> bool {
        !self.unsafe_entries.is_empty()
            || !self.duplicate_entries.is_empty()
            || !self.errors.is_empty()
    }
}

pub fn parse_manifest(bytes: &[u8]) -> Result<Manifest, String> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(format!("manifest exceeds {MAX_MANIFEST_BYTES} byte limit"));
    }
    let m: Manifest =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid manifest JSON: {e}"))?;
    if m.name.trim().is_empty() || m.version.trim().is_empty() {
        return Err("manifest name and version must be nonempty".into());
    }
    for p in m
        .expected
        .iter()
        .chain(&m.generated)
        .chain(m.build_system.iter().flat_map(|b| b.backend_path.iter()))
    {
        validate_manifest_path(p)?;
    }
    if let Some(bs) = &m.build_system {
        if bs.backend.trim().is_empty() {
            return Err("build-system backend must be nonempty".into());
        }
    }
    Ok(m)
}

fn validate_manifest_path(path: &str) -> Result<(), String> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path
            .split('/')
            .any(|c| c.is_empty() || c == "." || c == "..")
    {
        return Err(format!("unsafe manifest path: {path}"));
    }
    Ok(())
}

fn valid_archive_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|c| !c.is_empty() && c != "." && c != "..")
}

fn sha256_hex(bytes: &[u8]) -> String {
    // Small self-contained SHA-256 implementation is avoided; checksum is provided by a crate.
    format!("{:x}", sha2::Sha256::digest(bytes))
}

pub fn audit(archive_bytes: &[u8], archive_label: &str, manifest: &Manifest) -> Report {
    let mut report = Report {
        project: format!("{}-{}", manifest.name, manifest.version),
        archive: archive_label.into(),
        files: BTreeMap::new(),
        missing: vec![],
        unexpected: vec![],
        metadata_mismatches: vec![],
        unsafe_entries: vec![],
        duplicate_entries: vec![],
        errors: vec![],
    };
    if archive_bytes.len() > MAX_ARCHIVE_BYTES {
        report
            .errors
            .push(format!("archive exceeds {MAX_ARCHIVE_BYTES} byte limit"));
        return report;
    }
    let decoded = if archive_label.ends_with(".gz") || archive_label.ends_with(".tgz") {
        // MultiGzDecoder consumes concatenated gzip members; the byte cap applies
        // across all members rather than permitting a second oversized stream.
        let decoder = flate2::read::MultiGzDecoder::new(archive_bytes);
        let mut out = Vec::new();
        if let Err(e) = decoder
            .take(MAX_UNCOMPRESSED_BYTES + 1)
            .read_to_end(&mut out)
        {
            report.errors.push(format!("invalid gzip stream: {e}"));
            return report;
        }
        if out.len() as u64 > MAX_UNCOMPRESSED_BYTES {
            report.errors.push(format!(
                "uncompressed archive exceeds {MAX_UNCOMPRESSED_BYTES} byte limit"
            ));
            return report;
        }
        out
    } else {
        archive_bytes.to_vec()
    };
    let mut seen = BTreeSet::new();
    let mut metadata = BTreeMap::<String, String>::new();
    let mut total = 0u64;
    let mut ar = Archive::new(Cursor::new(decoded));
    let entries = match ar.entries() {
        Ok(e) => e,
        Err(e) => {
            report.errors.push(format!("invalid tar archive: {e}"));
            return report;
        }
    };
    for (idx, entry) in entries.enumerate() {
        if idx >= MAX_ENTRIES {
            report
                .errors
                .push(format!("archive exceeds {MAX_ENTRIES} entry limit"));
            break;
        }
        let mut entry = match entry {
            Ok(e) => e,
            Err(e) => {
                report.errors.push(format!("invalid tar entry: {e}"));
                continue;
            }
        };
        let raw = match entry.path() {
            Ok(p) => p.to_string_lossy().into_owned(),
            Err(e) => {
                report.errors.push(format!("invalid entry path: {e}"));
                continue;
            }
        };
        let path = raw.trim_end_matches('/').to_string();
        if !valid_archive_path(&path) {
            report.unsafe_entries.push(raw.clone());
            continue;
        }
        if !seen.insert(path.clone()) {
            report.duplicate_entries.push(path);
            continue;
        }
        let ty = entry.header().entry_type();
        if ty == EntryType::Directory {
            continue;
        }
        if ty != EntryType::Regular && ty != EntryType::Continuous {
            report
                .unsafe_entries
                .push(format!("{raw} (non-regular entry)"));
            continue;
        }
        let size = match entry.header().size() {
            Ok(n) => n,
            Err(e) => {
                report.errors.push(format!("{raw}: invalid size: {e}"));
                continue;
            }
        };
        total = match total.checked_add(size) {
            Some(n) => n,
            None => {
                report.errors.push("archive size overflow".into());
                break;
            }
        };
        if total > MAX_UNCOMPRESSED_BYTES {
            report.errors.push(format!(
                "file contents exceed {MAX_UNCOMPRESSED_BYTES} byte limit"
            ));
            break;
        }
        let mut bytes = Vec::with_capacity(size.min(usize::MAX as u64) as usize);
        if let Err(e) = entry.read_to_end(&mut bytes) {
            report.errors.push(format!("{raw}: cannot read entry: {e}"));
            continue;
        }
        if bytes.len() as u64 != size {
            report
                .errors
                .push(format!("{raw}: declared size differs from content size"));
            continue;
        }
        if raw.ends_with("/PKG-INFO")
            || raw == "PKG-INFO"
            || raw.ends_with("/pyproject.toml")
            || raw == "pyproject.toml"
        {
            if let Ok(text) = std::str::from_utf8(&bytes) {
                metadata.insert(path.clone(), text.to_owned());
            }
        }
        report.files.insert(
            path,
            EntryInfo {
                size,
                sha256: sha256_hex(&bytes),
            },
        );
    }
    let expected: BTreeSet<String> = manifest
        .expected
        .iter()
        .cloned()
        .chain(manifest.generated.iter().cloned())
        .collect();
    for path in &expected {
        if !report.files.contains_key(path) {
            report.missing.push(path.clone());
        }
    }
    for path in report.files.keys() {
        if !expected.contains(path) {
            report.unexpected.push(path.clone());
        }
    }
    for p in ["PKG-INFO", "pyproject.toml"] {
        let suffix = format!("/{p}");
        let matches: Vec<_> = report
            .files
            .keys()
            .filter(|k| *k == p || k.ends_with(&suffix))
            .collect();
        if matches.len() != 1 {
            report
                .metadata_mismatches
                .push(format!("expected exactly one {p}, found {}", matches.len()));
        }
    }
    if let Some((_, pkg_info)) = metadata
        .iter()
        .find(|(p, _)| p.ends_with("/PKG-INFO") || *p == "PKG-INFO")
    {
        let fields = parse_header_fields(pkg_info);
        let name = fields.get("name").map(String::as_str);
        let version = fields.get("version").map(String::as_str);
        if name.is_none_or(|v| !v.eq_ignore_ascii_case(&manifest.name)) {
            report
                .metadata_mismatches
                .push("PKG-INFO Name does not match manifest".into());
        }
        if version != Some(manifest.version.as_str()) {
            report
                .metadata_mismatches
                .push("PKG-INFO Version does not match manifest".into());
        }
    }
    if let Some(bs) = &manifest.build_system {
        if let Some((_, pyproject)) = metadata
            .iter()
            .find(|(p, _)| p.ends_with("/pyproject.toml") || *p == "pyproject.toml")
        {
            let declarations = parse_build_system(pyproject);
            if declarations.as_ref().and_then(|d| d.get("build-backend")) != Some(&bs.backend) {
                report
                    .metadata_mismatches
                    .push("pyproject.toml build backend does not match manifest".into());
            }
            for req in &bs.requires {
                if !declarations
                    .as_ref()
                    .is_some_and(|d| list_contains(d.get("requires"), req))
                {
                    report
                        .metadata_mismatches
                        .push(format!("pyproject.toml omits build requirement {req}"));
                }
            }
            for path in &bs.backend_path {
                if !declarations
                    .as_ref()
                    .is_some_and(|d| list_contains(d.get("backend-path"), path))
                {
                    report
                        .metadata_mismatches
                        .push(format!("pyproject.toml omits backend-path entry {path}"));
                }
            }
        }
    }
    report.metadata_mismatches.sort();
    report.metadata_mismatches.dedup();
    report
}

fn parse_header_fields(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            Some((key.trim().to_ascii_lowercase(), value.trim().to_owned()))
        })
        .collect()
}

// Deliberately parse only PEP 518's simple build-system table and string arrays.
// Unsupported TOML syntax is treated as absent declarations, which is safe for
// an auditor because it produces a mismatch rather than silently accepting it.
fn parse_build_system(text: &str) -> Option<BTreeMap<String, String>> {
    let mut in_section = false;
    let mut result = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.split('#').next()?.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line == "[build-system]";
            continue;
        }
        if !in_section || line.is_empty() {
            continue;
        }
        let (key, value) = line.split_once('=')?;
        let key = key.trim().to_owned();
        let value = value.trim();
        if key == "build-backend" {
            result.insert(key, unquote(value)?);
        } else if key == "requires" || key == "backend-path" {
            let contents = value.strip_prefix('[')?.strip_suffix(']')?;
            let values = contents
                .split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(unquote)
                .collect::<Option<Vec<_>>>()?;
            result.insert(key, values.join("\n"));
        }
    }
    Some(result)
}

fn unquote(value: &str) -> Option<String> {
    let value = value.trim();
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        Some(value[1..value.len() - 1].to_owned())
    } else {
        None
    }
}

fn list_contains(value: Option<&String>, needle: &str) -> bool {
    value.is_some_and(|v| v.split('\n').any(|item| item == needle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tar::{Builder, Header};

    #[test]
    fn rejects_unsafe_manifest_paths() {
        assert!(parse_manifest(br#"{"name":"x","version":"1","expected":["../secret"]}"#).is_err());
    }

    #[test]
    fn build_declarations_are_parsed_as_values_not_substrings() {
        let manifest = parse_manifest(br#"{"name":"sample","version":"1","build_system":{"backend":"good.backend","requires":["good>=1"]}}"#).unwrap();
        let mut tar = Builder::new(Vec::new());
        for (name, content) in [
            ("PKG-INFO", b"Name: sample\nVersion: 1\n".as_slice()),
            ("pyproject.toml", b"[build-system]\nrequires = [\"bad-good>=1\"]\nbuild-backend = \"bad.good.backend\"\n".as_slice()),
        ] {
            let mut h = Header::new_gnu(); h.set_size(content.len() as u64); h.set_mode(0o644); h.set_cksum();
            tar.append_data(&mut h, format!("sample-1/{name}"), content).unwrap();
        }
        tar.finish().unwrap();
        let report = audit(&tar.into_inner().unwrap(), "sample.tar", &manifest);
        assert!(report
            .metadata_mismatches
            .iter()
            .any(|m| m.contains("backend")));
        assert!(report
            .metadata_mismatches
            .iter()
            .any(|m| m.contains("requirement")));
    }

    #[test]
    fn archive_paths_metadata_and_file_sets_are_audited() {
        let manifest = parse_manifest(br#"{"name":"sample","version":"1.0","expected":["sample-1.0/module.py","sample-1.0/PKG-INFO","sample-1.0/pyproject.toml"],"build_system":{"requires":["setuptools>=68"],"backend":"setuptools.build_meta"}}"#).unwrap();
        let mut tar = Builder::new(Vec::new());
        for (name, content) in [
            ("module.py", b"VALUE = 1\n".as_slice()),
            ("PKG-INFO", b"Name: sample\nVersion: 1.0\n".as_slice()),
            ("pyproject.toml", b"[build-system]\nrequires = [\"setuptools>=68\"]\nbuild-backend = \"setuptools.build_meta\"\n".as_slice()),
            ("extra.txt", b"extra\n".as_slice()),
        ] {
            let mut h = Header::new_gnu(); h.set_size(content.len() as u64); h.set_mode(0o644); h.set_cksum();
            tar.append_data(&mut h, format!("sample-1.0/{name}"), content).unwrap();
        }
        tar.finish().unwrap();
        let report = audit(&tar.into_inner().unwrap(), "sample.tar", &manifest);
        assert_eq!(report.missing, Vec::<String>::new());
        assert_eq!(report.unexpected, vec!["sample-1.0/extra.txt"]);
        assert!(!report.has_unsafe());
    }

    #[test]
    fn rejects_traversal_entry_without_extracting_it() {
        let manifest = parse_manifest(br#"{"name":"x","version":"1"}"#).unwrap();
        let mut tar = Builder::new(Vec::new());
        let content = b"danger";
        let mut h = Header::new_gnu();
        h.set_size(content.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        h.as_mut_bytes()[..10].copy_from_slice(b"../outside");
        h.set_cksum();
        tar.append(&h, &content[..]).unwrap();
        tar.finish().unwrap();
        let report = audit(&tar.into_inner().unwrap(), "x.tar", &manifest);
        assert_eq!(report.unsafe_entries, vec!["../outside"]);
        assert!(report.files.is_empty());
    }
}
