use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::{BTreeMap, BTreeSet}, fs, io::{Read, Write}, path::{Component, Path, PathBuf}};

const MAGIC: &[u8; 8] = b"BPCAP001";
const MAX_CAPSULE: u64 = 512 * 1024 * 1024;
const MAX_FILE: u64 = 128 * 1024 * 1024;
const MAX_FILES: usize = 20_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileRecord { pub path: String, pub size: u64, pub sha256: String }
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Dependency { pub name: String, pub version: String, pub digest: String }
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub schema: String,
    pub source: Vec<FileRecord>,
    pub dependencies: Vec<Dependency>,
    pub parameters: BTreeMap<String, String>,
    pub environment: BTreeMap<String, String>,
    pub outputs: Vec<FileRecord>,
    pub evidence_limitations: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic { pub code: String, pub path: Option<String>, pub message: String }
#[derive(Debug, Serialize)]
pub struct Verification { pub valid: bool, pub integrity: String, pub claims: String, pub diagnostics: Vec<Diagnostic>, pub manifest: Option<Manifest> }
#[derive(Debug, Clone)]
pub struct CreateOptions { pub source_root: PathBuf, pub output_root: PathBuf, pub source_paths: Vec<String>, pub output_paths: Vec<String>, pub dependencies: Vec<Dependency>, pub parameters: BTreeMap<String, String>, pub environment: BTreeMap<String, String> }
#[derive(Debug)]
pub struct Error(pub String);
impl std::fmt::Display for Error { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for Error {}
fn err<T>(s: impl Into<String>) -> Result<T, Error> { Err(Error(s.into())) }
fn digest(bytes: &[u8]) -> String { hex::encode(Sha256::digest(bytes)) }

fn safe_relative(raw: &str) -> Result<PathBuf, Error> {
    let path = Path::new(raw);
    if raw.is_empty() || raw.contains('\\') || path.is_absolute() || path.components().any(|c| !matches!(c, Component::Normal(_))) { return err(format!("unsafe relative path: {raw}")); }
    Ok(path.to_path_buf())
}
fn read_regular(root: &Path, relative: &str) -> Result<Vec<u8>, Error> {
    let rel = safe_relative(relative)?;
    let mut cursor = root.to_path_buf();
    for component in rel.components() {
        cursor.push(component);
        let meta = fs::symlink_metadata(&cursor).map_err(|e| Error(format!("{}: {e}", cursor.display())))?;
        if meta.file_type().is_symlink() { return err(format!("symlink forbidden: {relative}")); }
    }
    let meta = fs::metadata(&cursor).map_err(|e| Error(format!("{}: {e}", cursor.display())))?;
    if !meta.is_file() || meta.len() > MAX_FILE { return err(format!("not a bounded regular file: {relative}")); }
    fs::read(cursor).map_err(|e| Error(e.to_string()))
}
type FileSet = (Vec<FileRecord>, BTreeMap<String, Vec<u8>>);
fn records(root: &Path, paths: &[String]) -> Result<FileSet, Error> {
    if paths.len() > MAX_FILES { return err("too many files"); }
    let mut sorted = paths.to_vec(); sorted.sort();
    if sorted.windows(2).any(|w| w[0] == w[1]) { return err("duplicate file path"); }
    let mut out = Vec::with_capacity(sorted.len()); let mut data = BTreeMap::new();
    for path in sorted { let bytes = read_regular(root, &path)?; out.push(FileRecord { path: path.clone(), size: bytes.len() as u64, sha256: digest(&bytes) }); data.insert(path, bytes); }
    Ok((out, data))
}
pub fn create(options: &CreateOptions) -> Result<Vec<u8>, Error> {
    let (source, mut files) = records(&options.source_root, &options.source_paths)?;
    let (outputs, output_files) = records(&options.output_root, &options.output_paths)?;
    files.extend(output_files);
    if files.len() > MAX_FILES { return err("too many total files"); }
    let mut dependencies = options.dependencies.clone(); dependencies.sort_by(|a,b| a.name.cmp(&b.name));
    if dependencies.windows(2).any(|w| w[0].name == w[1].name) { return err("duplicate dependency name"); }
    for d in &dependencies { if d.name.is_empty() || d.version.is_empty() || d.digest.len() != 64 || !d.digest.bytes().all(|b| b.is_ascii_hexdigit()) { return err("invalid dependency identity"); } }
    let manifest = Manifest { schema: "build-provenance-capsule/v1".into(), source, dependencies, parameters: options.parameters.clone(), environment: options.environment.clone(), outputs, evidence_limitations: "Digests prove capsule consistency only. Declared parameters, environment, dependency identities, and build relationships are untrusted claims; this capsule does not prove who built artifacts or that the declared process produced them.".into() };
    let manifest_bytes = serde_json::to_vec(&manifest).map_err(|e| Error(e.to_string()))?;
    let mut archive = Vec::new();
    { let mut builder = tar::Builder::new(&mut archive); builder.mode(tar::HeaderMode::Deterministic);
      for (path, bytes) in files { let mut header = tar::Header::new_gnu(); header.set_size(bytes.len() as u64); header.set_mode(0o644); header.set_uid(0); header.set_gid(0); header.set_mtime(0); header.set_cksum(); builder.append_data(&mut header, path, bytes.as_slice()).map_err(|e| Error(e.to_string()))?; }
      let mut header = tar::Header::new_gnu(); header.set_size(manifest_bytes.len() as u64); header.set_mode(0o644); header.set_uid(0); header.set_gid(0); header.set_mtime(0); header.set_cksum(); builder.append_data(&mut header, "manifest.json", manifest_bytes.as_slice()).map_err(|e| Error(e.to_string()))?;
      builder.finish().map_err(|e| Error(e.to_string()))?;
    }
    if archive.len() as u64 > MAX_CAPSULE { return err("capsule exceeds size limit"); }
    let mut capsule = MAGIC.to_vec(); capsule.extend_from_slice(&(manifest_bytes.len() as u64).to_be_bytes()); capsule.extend_from_slice(&manifest_bytes); capsule.extend_from_slice(&(archive.len() as u64).to_be_bytes()); capsule.extend_from_slice(&archive); let checksum = Sha256::digest(&capsule); capsule.extend_from_slice(&checksum); Ok(capsule)
}

pub fn verify(bytes: &[u8]) -> Verification {
    let mut diagnostics = Vec::new(); let mut manifest = None;
    let fail = |code: &str, message: String| Diagnostic { code: code.into(), path: None, message };
    if bytes.len() as u64 > MAX_CAPSULE { diagnostics.push(fail("size_limit", "capsule exceeds size limit".into())); }
    else if bytes.len() < 8 + 8 + 8 + 32 { diagnostics.push(fail("truncated", "capsule is truncated".into())); }
    else if &bytes[..8] != MAGIC { diagnostics.push(fail("bad_magic", "unsupported capsule format".into())); }
    else {
        let end = bytes.len() - 32; let expected = Sha256::digest(&bytes[..end]);
        if expected.as_slice() != &bytes[end..] { diagnostics.push(fail("capsule_digest_mismatch", "capsule checksum mismatch".into())); }
        let mlen = u64::from_be_bytes(bytes[8..16].try_into().unwrap()) as usize;
        if mlen > end.saturating_sub(24) { diagnostics.push(fail("truncated", "manifest length exceeds capsule".into())); }
        else { let mstart=16; let mend=mstart+mlen;
            match serde_json::from_slice::<Manifest>(&bytes[mstart..mend]) {
                Err(e) => diagnostics.push(fail("invalid_manifest", format!("manifest JSON invalid: {e}"))),
                Ok(m) => { if m.schema != "build-provenance-capsule/v1" { diagnostics.push(fail("unsupported_schema", m.schema.clone())); }
                    let alen = if mend + 8 <= end { u64::from_be_bytes(bytes[mend..mend+8].try_into().unwrap()) as usize } else { usize::MAX };
                    if alen == usize::MAX || mend + 8 + alen != end { diagnostics.push(fail("archive_length", "archive length does not match capsule".into())); }
                    else { manifest = Some(m.clone()); validate_archive(&bytes[mend+8..end], &m, &mut diagnostics); }
                }
            }
        }
    }
    Verification { valid: diagnostics.is_empty(), integrity: if diagnostics.is_empty() { "verified" } else { "failed" }.into(), claims: "untrusted_declarations_without_attestation".into(), diagnostics, manifest }
}
fn validate_archive(archive: &[u8], manifest: &Manifest, diagnostics: &mut Vec<Diagnostic>) {
    let mut expected = BTreeMap::new(); let mut paths = BTreeSet::new();
    for record in manifest.source.iter().chain(&manifest.outputs) {
        match safe_relative(&record.path) { Err(e) => diagnostics.push(Diagnostic { code:"unsafe_path".into(), path:Some(record.path.clone()), message:e.to_string() }), Ok(_) => { if !paths.insert(record.path.clone()) { diagnostics.push(Diagnostic { code:"duplicate_path".into(), path:Some(record.path.clone()), message:"path appears more than once".into() }); } expected.insert(record.path.clone(), (record.size, record.sha256.clone())); } }
    }
    if expected.len() > MAX_FILES { diagnostics.push(Diagnostic { code:"file_limit".into(), path:None, message:"manifest contains too many files".into() }); return; }
    let mut seen = BTreeSet::new();
    let mut archive_reader = tar::Archive::new(archive);
    let mut ar = match archive_reader.entries() { Ok(e) => e, Err(e) => { diagnostics.push(Diagnostic { code:"invalid_archive".into(), path:None, message:e.to_string() }); return; } };
    for entry in &mut ar {
        let mut entry = match entry { Ok(e) => e, Err(e) => { diagnostics.push(Diagnostic { code:"invalid_archive".into(), path:None, message:e.to_string() }); return; } };
        let path = match entry.path() { Ok(p) => p.to_string_lossy().to_string(), Err(e) => { diagnostics.push(Diagnostic { code:"invalid_path".into(), path:None, message:e.to_string() }); continue; } };
        if safe_relative(&path).is_err() || !entry.header().entry_type().is_file() { diagnostics.push(Diagnostic { code:"unsafe_archive_entry".into(), path:Some(path), message:"archive path or entry type is unsafe".into() }); continue; }
        if !seen.insert(path.clone()) { diagnostics.push(Diagnostic { code:"duplicate_archive_entry".into(), path:Some(path), message:"duplicate archive path".into() }); continue; }
        let size = match entry.header().size() { Ok(s) if s <= MAX_FILE => s, _ => { diagnostics.push(Diagnostic { code:"file_size".into(), path:Some(path), message:"archive entry exceeds file limit".into() }); continue; } };
        let mut data = Vec::with_capacity(size as usize); if let Err(e) = entry.read_to_end(&mut data) { diagnostics.push(Diagnostic { code:"archive_read".into(), path:Some(path), message:e.to_string() }); continue; }
        if path == "manifest.json" { continue; }
        match expected.get(&path) { None => diagnostics.push(Diagnostic { code:"unexpected_file".into(), path:Some(path), message:"file is not declared in manifest".into() }), Some((declared, hash)) => { if *declared != size || *hash != digest(&data) { diagnostics.push(Diagnostic { code:"file_digest_mismatch".into(), path:Some(path), message:"size or digest does not match manifest".into() }); } } }
    }
    for path in expected.keys() { if !seen.contains(path) { diagnostics.push(Diagnostic { code:"missing_file".into(), path:Some(path.clone()), message:"declared file is absent from archive".into() }); } }
}
pub fn read_bounded(path: &Path) -> Result<Vec<u8>, Error> { let f=fs::File::open(path).map_err(|e| Error(e.to_string()))?; let mut bytes=Vec::new(); f.take(MAX_CAPSULE+1).read_to_end(&mut bytes).map_err(|e| Error(e.to_string()))?; if bytes.len() as u64 > MAX_CAPSULE { return err("capsule exceeds size limit"); } Ok(bytes) }
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), Error> { let tmp=path.with_extension("capsule.tmp"); let mut f=fs::File::create(&tmp).map_err(|e| Error(e.to_string()))?; f.write_all(bytes).map_err(|e| Error(e.to_string()))?; f.sync_all().map_err(|e| Error(e.to_string()))?; fs::rename(tmp,path).map_err(|e| Error(e.to_string())) }
