use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::{BTreeMap, BTreeSet}, fs::{self, File}, io::{self, Read}, path::{Component, Path, PathBuf}};
use thiserror::Error;

pub const SCHEMA_VERSION: u32 = 1;
const MAX_ENTRIES: usize = 100_000;
const MAX_METADATA_BYTES: u64 = 1_048_576;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    pub toolchain: BTreeMap<String, String>,
    pub environment: BTreeMap<String, String>,
    pub inputs: Vec<FileRecord>,
    pub outputs: Vec<FileRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileRecord {
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticKind { Symlink, UnsupportedFile }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic { pub path: String, pub kind: DiagnosticKind, pub message: String }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScanResult { pub manifest: Manifest, pub diagnostics: Vec<Diagnostic> }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Difference { pub path: String, pub class: String, pub side: String, pub expected: Option<FileRecord>, pub actual: Option<FileRecord> }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Comparison { pub reproducible: bool, pub differences: Vec<Difference>, pub metadata_differences: Vec<String> }

#[derive(Debug, Error)]
pub enum AttestError {
    #[error("I/O error at {path}: {source}")]
    Io { path: PathBuf, #[source] source: io::Error },
    #[error("invalid manifest: {0}")]
    Invalid(String),
}
fn ioerr(path: &Path, source: io::Error) -> AttestError { AttestError::Io { path: path.to_owned(), source } }

fn normalize_rel(path: &Path) -> Result<String, AttestError> {
    let mut parts = Vec::new();
    for c in path.components() {
        match c { Component::Normal(s) => parts.push(s.to_str().ok_or_else(|| AttestError::Invalid("non-UTF-8 paths are unsupported".into()))?), Component::CurDir => {}, _ => return Err(AttestError::Invalid(format!("path is not a safe relative path: {}", path.display()))) }
    }
    if parts.is_empty() { return Err(AttestError::Invalid("empty path".into())); }
    Ok(parts.join("/"))
}

fn hash_file(path: &Path) -> Result<(String, u64), AttestError> {
    let mut f = File::open(path).map_err(|e| ioerr(path, e))?;
    let mut h = Sha256::new(); let mut size = 0u64; let mut buf = [0u8; 65536];
    loop { let n = f.read(&mut buf).map_err(|e| ioerr(path, e))?; if n == 0 { break; } size = size.checked_add(n as u64).ok_or_else(|| AttestError::Invalid("file size overflow".into()))?; h.update(&buf[..n]); }
    Ok((hex::encode(h.finalize()), size))
}

fn scan_tree(root: &Path) -> Result<(Vec<FileRecord>, Vec<Diagnostic>), AttestError> {
    let root = fs::canonicalize(root).map_err(|e| ioerr(root, e))?;
    let mut stack = vec![root.clone()]; let mut records = Vec::new(); let mut diagnostics = Vec::new();
    while let Some(dir) = stack.pop() {
        let mut entries = fs::read_dir(&dir).map_err(|e| ioerr(&dir, e))?.collect::<Result<Vec<_>, _>>().map_err(|e| ioerr(&dir, e))?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path(); let rel = normalize_rel(path.strip_prefix(&root).map_err(|_| AttestError::Invalid("walk escaped scan root".into()))?)?;
            let meta = fs::symlink_metadata(&path).map_err(|e| ioerr(&path, e))?;
            if meta.file_type().is_symlink() { diagnostics.push(Diagnostic { path: rel, kind: DiagnosticKind::Symlink, message: "symlinks are not followed or hashed".into() }); continue; }
            if meta.is_dir() { stack.push(path); continue; }
            if meta.is_file() {
                if records.len() >= MAX_ENTRIES { return Err(AttestError::Invalid(format!("tree exceeds {MAX_ENTRIES} files"))); }
                let (sha256, size) = hash_file(&path)?; records.push(FileRecord { path: rel, sha256, size });
            } else { diagnostics.push(Diagnostic { path: rel, kind: DiagnosticKind::UnsupportedFile, message: "filesystem object is not a regular file or directory".into() }); }
        }
    }
    records.sort_by(|a,b| a.path.cmp(&b.path)); diagnostics.sort_by(|a,b| a.path.cmp(&b.path)); Ok((records, diagnostics))
}

pub fn scan(root: &Path, toolchain: BTreeMap<String,String>, environment: BTreeMap<String,String>) -> Result<ScanResult, AttestError> {
    validate_metadata(&toolchain, "toolchain")?; validate_metadata(&environment, "environment")?;
    let (inputs, diagnostics) = scan_tree(root)?;
    Ok(ScanResult { manifest: Manifest { schema_version: SCHEMA_VERSION, toolchain, environment, inputs, outputs: Vec::new() }, diagnostics })
}

pub fn attest(mut manifest: Manifest, output_root: &Path) -> Result<Manifest, AttestError> {
    validate_manifest(&manifest)?;
    let (outputs, _) = scan_tree(output_root)?; manifest.outputs = outputs; Ok(manifest)
}

fn validate_metadata(map: &BTreeMap<String,String>, label: &str) -> Result<(), AttestError> {
    if map.len() > 256 { return Err(AttestError::Invalid(format!("{label} has more than 256 entries"))); }
    for (k,v) in map { if k.is_empty() || k.len() > 256 || v.len() as u64 > MAX_METADATA_BYTES { return Err(AttestError::Invalid(format!("invalid {label} key or oversized value"))); } }
    Ok(())
}
pub fn validate_manifest(m: &Manifest) -> Result<(), AttestError> {
    if m.schema_version != SCHEMA_VERSION { return Err(AttestError::Invalid(format!("unsupported schema version {}", m.schema_version))); }
    validate_metadata(&m.toolchain, "toolchain")?; validate_metadata(&m.environment, "environment")?;
    for list in [&m.inputs, &m.outputs] {
        if list.len() > MAX_ENTRIES { return Err(AttestError::Invalid("manifest entry limit exceeded".into())); }
        let mut previous: Option<&str> = None;
        for f in list {
            let canonical = normalize_rel(Path::new(&f.path))?;
            if canonical != f.path || previous.is_some_and(|p| p >= f.path.as_str()) { return Err(AttestError::Invalid("manifest paths must be normalized, unique, and sorted".into())); }
            if f.sha256.len() != 64 || !f.sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) { return Err(AttestError::Invalid(format!("invalid SHA-256 for {}", f.path))); }
            previous = Some(&f.path);
        }
    }
    Ok(())
}

pub fn compare(expected: &Manifest, actual: &Manifest) -> Result<Comparison, AttestError> {
    validate_manifest(expected)?; validate_manifest(actual)?;
    let mut differences = Vec::new();
    diff_records("input", &expected.inputs, &actual.inputs, &mut differences);
    diff_records("output", &expected.outputs, &actual.outputs, &mut differences);
    differences.sort_by(|a,b| (&a.side,&a.path,&a.class).cmp(&(&b.side,&b.path,&b.class)));
    let mut metadata_differences = Vec::new();
    if expected.toolchain != actual.toolchain { metadata_differences.push("toolchain".into()); }
    if expected.environment != actual.environment { metadata_differences.push("environment".into()); }
    Ok(Comparison { reproducible: differences.is_empty() && metadata_differences.is_empty(), differences, metadata_differences })
}
fn diff_records(side: &str, left: &[FileRecord], right: &[FileRecord], out: &mut Vec<Difference>) {
    let l: BTreeMap<_,_> = left.iter().map(|r| (r.path.as_str(), r)).collect(); let r: BTreeMap<_,_> = right.iter().map(|x| (x.path.as_str(), x)).collect();
    for path in l.keys().chain(r.keys()).copied().collect::<BTreeSet<_>>() {
        match (l.get(path), r.get(path)) {
            (Some(a),Some(b)) if a.sha256 != b.sha256 || a.size != b.size => out.push(Difference { path:path.into(), class:"changed".into(), side:side.into(), expected:Some((*a).clone()), actual:Some((*b).clone()) }),
            (Some(a),None) => out.push(Difference { path:path.into(), class:"missing".into(), side:side.into(), expected:Some((*a).clone()), actual:None }),
            (None,Some(b)) => out.push(Difference { path:path.into(), class:"unexpected".into(), side:side.into(), expected:None, actual:Some((*b).clone()) }), _ => {}
        }
    }
}

pub fn canonical_json<T: Serialize>(value: &T) -> Result<String, AttestError> { serde_json::to_string_pretty(value).map_err(|e| AttestError::Invalid(e.to_string())) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_scan_and_precise_input_output_differences() {
        let a=tempfile::tempdir().unwrap(); let b=tempfile::tempdir().unwrap();
        fs::write(a.path().join("same"),"one").unwrap(); fs::write(b.path().join("same"),"two").unwrap();
        fs::write(a.path().join("gone"),"x").unwrap(); fs::write(b.path().join("new"),"x").unwrap();
        let first=scan(a.path(),BTreeMap::new(),BTreeMap::new()).unwrap(); let again=scan(a.path(),BTreeMap::new(),BTreeMap::new()).unwrap();
        assert_eq!(first.manifest.inputs,again.manifest.inputs);
        let mut left=first.manifest; left.outputs=vec![FileRecord{path:"bin/app".into(),sha256:"a".repeat(64),size:1}];
        let mut right=scan(b.path(),BTreeMap::new(),BTreeMap::new()).unwrap().manifest; right.outputs=vec![FileRecord{path:"bin/app".into(),sha256:"b".repeat(64),size:1}];
        let c=compare(&left,&right).unwrap();
        assert_eq!(c.differences.iter().map(|d|(d.side.as_str(),d.path.as_str(),d.class.as_str())).collect::<Vec<_>>(),vec![("input","gone","missing"),("input","new","unexpected"),("input","same","changed"),("output","bin/app","changed")]);
        assert!(!c.reproducible);
    }
    #[cfg(unix)]
    #[test]
    fn symlinks_are_diagnosed_without_following() { use std::os::unix::fs::symlink; let d=tempfile::tempdir().unwrap(); symlink("absent",d.path().join("link")).unwrap(); let s=scan(d.path(),BTreeMap::new(),BTreeMap::new()).unwrap(); assert_eq!(s.diagnostics[0].kind,DiagnosticKind::Symlink); }
}
