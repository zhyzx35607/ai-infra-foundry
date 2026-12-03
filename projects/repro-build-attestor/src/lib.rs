pub mod compare;
pub mod signing;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};
use thiserror::Error;

pub const SCHEMA_VERSION: u32 = 1;
const MAX_ENTRIES: usize = 100_000;
const MAX_METADATA_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(default = "schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub source_files: Vec<SourceFile>,
    #[serde(default)]
    pub environment_allowlist: Vec<String>,
    #[serde(default)]
    pub environment: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub toolchain: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub dependencies: Vec<Dependency>,
    #[serde(default)]
    pub build_inputs: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub artifacts: Vec<Artifact>,
    #[serde(default)]
    pub volatile_fields: Vec<String>,
}

fn schema_version() -> u32 {
    SCHEMA_VERSION
}

impl Default for Manifest {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            name: String::new(),
            source_files: Vec::new(),
            environment_allowlist: Vec::new(),
            environment: BTreeMap::new(),
            toolchain: BTreeMap::new(),
            dependencies: Vec::new(),
            build_inputs: BTreeMap::new(),
            artifacts: Vec::new(),
            volatile_fields: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SourceFile {
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    pub id: String,
    pub name: String,
    pub version: String,
    pub source: String,
    #[serde(default)]
    pub checksum: Option<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Attestation {
    pub schema_version: u32,
    pub manifest: Manifest,
    pub manifest_sha256: String,
    pub omitted_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<signing::Signature>,
}

#[derive(Debug, Error)]
pub enum AttestError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid attestation: {0}")]
    Invalid(String),
}

fn ioerr(path: &Path, source: io::Error) -> AttestError {
    AttestError::Io {
        path: path.to_owned(),
        source,
    }
}

fn normalize_relative_path(path: &str) -> Result<(), AttestError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(AttestError::Invalid(format!(
            "path is not a normalized relative path: {path:?}"
        )));
    }
    Ok(())
}

fn hash_file(path: &Path) -> Result<(String, u64), AttestError> {
    let mut file = File::open(path).map_err(|error| ioerr(path, error))?;
    let mut hasher = Sha256::new();
    let mut size = 0_u64;
    let mut buffer = [0_u8; 65_536];
    loop {
        let count = file.read(&mut buffer).map_err(|error| ioerr(path, error))?;
        if count == 0 {
            break;
        }
        size = size
            .checked_add(count as u64)
            .ok_or_else(|| AttestError::Invalid("file size overflow".into()))?;
        hasher.update(&buffer[..count]);
    }
    Ok((hex::encode(hasher.finalize()), size))
}

fn scan_tree(root: &Path) -> Result<Vec<SourceFile>, AttestError> {
    let root = fs::canonicalize(root).map_err(|error| ioerr(root, error))?;
    let mut stack = vec![root.clone()];
    let mut records = Vec::new();
    while let Some(directory) = stack.pop() {
        let mut entries = fs::read_dir(&directory)
            .map_err(|error| ioerr(&directory, error))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| ioerr(&directory, error))?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let relative = path
                .strip_prefix(&root)
                .map_err(|_| AttestError::Invalid("tree walk escaped scan root".into()))?;
            let path_text = relative
                .components()
                .map(|component| {
                    component.as_os_str().to_str().ok_or_else(|| {
                        AttestError::Invalid("non-UTF-8 paths are unsupported".into())
                    })
                })
                .collect::<Result<Vec<_>, _>>()?
                .join("/");
            normalize_relative_path(&path_text)?;
            let metadata = fs::symlink_metadata(&path).map_err(|error| ioerr(&path, error))?;
            if metadata.file_type().is_symlink() {
                return Err(AttestError::Invalid(format!(
                    "symlink is not permitted in scanned tree: {path_text}"
                )));
            }
            if metadata.is_dir() {
                stack.push(path);
            } else if metadata.is_file() {
                if records.len() >= MAX_ENTRIES {
                    return Err(AttestError::Invalid(format!(
                        "tree exceeds {MAX_ENTRIES} files"
                    )));
                }
                let (sha256, size) = hash_file(&path)?;
                records.push(SourceFile {
                    path: path_text,
                    sha256,
                    size,
                });
            } else {
                return Err(AttestError::Invalid(format!(
                    "unsupported filesystem object in scanned tree: {path_text}"
                )));
            }
        }
    }
    records.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(records)
}

/// Hash source and artifact trees, normalize manifest arrays, and calculate the stable claim.
pub fn create_attestation(
    mut manifest: Manifest,
    source_root: Option<&Path>,
    artifact_root: Option<&Path>,
) -> Result<Attestation, AttestError> {
    if let Some(root) = source_root {
        manifest.source_files = scan_tree(root)?;
    }
    if let Some(root) = artifact_root {
        manifest.artifacts = scan_tree(root)?
            .into_iter()
            .map(|file| Artifact {
                path: file.path,
                sha256: file.sha256,
                size: file.size,
            })
            .collect();
    }
    normalize_manifest(&mut manifest);
    validate_manifest(&manifest)?;
    let omitted_fields = manifest.volatile_fields.clone();
    let manifest_sha256 = canonical_manifest_sha256(&manifest)?;
    Ok(Attestation {
        schema_version: SCHEMA_VERSION,
        manifest,
        manifest_sha256,
        omitted_fields,
        signature: None,
    })
}

fn normalize_manifest(manifest: &mut Manifest) {
    manifest
        .source_files
        .sort_by(|left, right| left.path.cmp(&right.path));
    manifest
        .artifacts
        .sort_by(|left, right| left.path.cmp(&right.path));
    manifest
        .dependencies
        .sort_by(|left, right| left.id.cmp(&right.id));
    manifest.environment_allowlist.sort();
    manifest.volatile_fields.sort();
    for dependency in &mut manifest.dependencies {
        dependency.dependencies.sort();
    }
}

fn validate_records<T>(
    records: &[T],
    label: &str,
    fields: impl Fn(&T) -> (&str, &str),
) -> Result<(), AttestError> {
    if records.len() > MAX_ENTRIES {
        return Err(AttestError::Invalid(format!("too many {label}")));
    }
    let mut previous: Option<&str> = None;
    for record in records {
        let (path, digest) = fields(record);
        normalize_relative_path(path)?;
        if previous.is_some_and(|prior| prior >= path) {
            return Err(AttestError::Invalid(format!(
                "{label} paths must be unique and sorted"
            )));
        }
        validate_sha256(digest, label)?;
        previous = Some(path);
    }
    Ok(())
}

fn validate_sha256(digest: &str, label: &str) -> Result<(), AttestError> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(AttestError::Invalid(format!("invalid SHA-256 in {label}")));
    }
    Ok(())
}

fn validate_json_map(
    map: &BTreeMap<String, serde_json::Value>,
    label: &str,
) -> Result<(), AttestError> {
    if map.len() > 4096 {
        return Err(AttestError::Invalid(format!("too many {label} entries")));
    }
    for (key, value) in map {
        if key.is_empty() || key.len() > 1024 {
            return Err(AttestError::Invalid(format!("invalid {label} key")));
        }
        let encoded =
            serde_json::to_vec(value).map_err(|error| AttestError::Invalid(error.to_string()))?;
        if encoded.len() > MAX_METADATA_BYTES {
            return Err(AttestError::Invalid(format!(
                "oversized {label} value for {key}"
            )));
        }
    }
    Ok(())
}

fn pointer_parts(pointer: &str) -> Result<Vec<String>, AttestError> {
    if !pointer.starts_with('/') || pointer.len() == 1 {
        return Err(AttestError::Invalid(format!(
            "volatile field must be a non-root JSON Pointer: {pointer:?}"
        )));
    }
    pointer[1..]
        .split('/')
        .map(|segment| {
            let mut decoded = String::new();
            let mut chars = segment.chars();
            while let Some(character) = chars.next() {
                if character == '~' {
                    match chars.next() {
                        Some('0') => decoded.push('~'),
                        Some('1') => decoded.push('/'),
                        _ => {
                            return Err(AttestError::Invalid("invalid JSON Pointer escape".into()))
                        }
                    }
                } else {
                    decoded.push(character);
                }
            }
            Ok(decoded)
        })
        .collect()
}

fn remove_pointer(value: &mut serde_json::Value, path: &[String]) {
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

fn canonical_manifest_bytes(manifest: &Manifest) -> Result<Vec<u8>, AttestError> {
    validate_manifest(manifest)?;
    let mut value =
        serde_json::to_value(manifest).map_err(|error| AttestError::Invalid(error.to_string()))?;
    for pointer in &manifest.volatile_fields {
        let parts = pointer_parts(pointer)?;
        remove_pointer(&mut value, &parts);
    }
    serde_json::to_vec(&value).map_err(|error| AttestError::Invalid(error.to_string()))
}

pub fn canonical_manifest_sha256(manifest: &Manifest) -> Result<String, AttestError> {
    Ok(hex::encode(Sha256::digest(canonical_manifest_bytes(
        manifest,
    )?)))
}

pub fn validate_manifest(manifest: &Manifest) -> Result<(), AttestError> {
    if manifest.schema_version != SCHEMA_VERSION {
        return Err(AttestError::Invalid(format!(
            "unsupported schema version {}",
            manifest.schema_version
        )));
    }
    if manifest.name.len() > 1024 {
        return Err(AttestError::Invalid("manifest name is too long".into()));
    }
    validate_records(&manifest.source_files, "source file", |file| {
        (&file.path, &file.sha256)
    })?;
    validate_records(&manifest.artifacts, "artifact", |file| {
        (&file.path, &file.sha256)
    })?;
    validate_json_map(&manifest.environment, "environment")?;
    validate_json_map(&manifest.toolchain, "toolchain")?;
    validate_json_map(&manifest.build_inputs, "build input")?;
    if manifest.environment_allowlist.len() > 4096
        || manifest.environment_allowlist.iter().any(String::is_empty)
        || manifest
            .environment_allowlist
            .windows(2)
            .any(|pair| pair[0] >= pair[1])
        || manifest
            .environment
            .keys()
            .any(|key| manifest.environment_allowlist.binary_search(key).is_err())
    {
        return Err(AttestError::Invalid(
            "environment allowlist must be sorted, unique, and include every recorded variable"
                .into(),
        ));
    }
    if manifest.dependencies.len() > MAX_ENTRIES {
        return Err(AttestError::Invalid("too many dependencies".into()));
    }
    let mut ids = BTreeSet::new();
    let mut previous_id: Option<&str> = None;
    for dependency in &manifest.dependencies {
        if dependency.id.is_empty()
            || dependency.name.is_empty()
            || dependency.version.is_empty()
            || dependency.source.is_empty()
            || previous_id.is_some_and(|prior| prior >= dependency.id.as_str())
            || !ids.insert(dependency.id.as_str())
            || dependency
                .dependencies
                .windows(2)
                .any(|pair| pair[0] >= pair[1])
        {
            return Err(AttestError::Invalid(
                "dependencies must have unique sorted ids and sorted edges".into(),
            ));
        }
        if let Some(checksum) = &dependency.checksum {
            validate_sha256(checksum, "dependency checksum")?;
        }
        previous_id = Some(&dependency.id);
    }
    for dependency in &manifest.dependencies {
        if dependency
            .dependencies
            .iter()
            .any(|id| !ids.contains(id.as_str()))
        {
            return Err(AttestError::Invalid(format!(
                "dependency {} references an unknown dependency id",
                dependency.id
            )));
        }
    }
    if manifest.volatile_fields.len() > 256
        || manifest
            .volatile_fields
            .windows(2)
            .any(|pair| pair[0] >= pair[1])
    {
        return Err(AttestError::Invalid(
            "volatile field pointers must be unique and sorted".into(),
        ));
    }
    for pointer in &manifest.volatile_fields {
        let parts = pointer_parts(pointer)?;
        if !matches!(
            parts.first().map(String::as_str),
            Some("environment" | "toolchain" | "build_inputs")
        ) {
            return Err(AttestError::Invalid(format!(
                "volatile field is not metadata: {pointer}"
            )));
        }
    }
    Ok(())
}

pub fn validate_attestation(attestation: &Attestation) -> Result<(), AttestError> {
    if attestation.schema_version != SCHEMA_VERSION {
        return Err(AttestError::Invalid(format!(
            "unsupported attestation schema version {}",
            attestation.schema_version
        )));
    }
    validate_manifest(&attestation.manifest)?;
    if attestation.omitted_fields != attestation.manifest.volatile_fields {
        return Err(AttestError::Invalid(
            "omitted field record does not match the manifest policy".into(),
        ));
    }
    let calculated = canonical_manifest_sha256(&attestation.manifest)?;
    if calculated != attestation.manifest_sha256 {
        return Err(AttestError::Invalid("manifest digest mismatch".into()));
    }
    Ok(())
}

#[derive(Serialize)]
struct SignaturePayload<'a> {
    domain: &'static str,
    schema_version: u32,
    manifest_sha256: &'a str,
    omitted_fields: &'a [String],
}

fn signature_payload(attestation: &Attestation) -> Result<Vec<u8>, AttestError> {
    serde_json::to_vec(&SignaturePayload {
        domain: "repro-build-attestor-signature-v1",
        schema_version: attestation.schema_version,
        manifest_sha256: &attestation.manifest_sha256,
        omitted_fields: &attestation.omitted_fields,
    })
    .map_err(|error| AttestError::Invalid(error.to_string()))
}

pub fn sign_attestation(attestation: &mut Attestation, seed_hex: &str) -> Result<(), AttestError> {
    validate_attestation(attestation)?;
    let payload = signature_payload(attestation)?;
    attestation.signature = Some(signing::sign(&payload, seed_hex).map_err(AttestError::Invalid)?);
    Ok(())
}

pub fn verify_attestation(attestation: &Attestation) -> Result<(), AttestError> {
    validate_attestation(attestation)?;
    let signature = attestation
        .signature
        .as_ref()
        .ok_or_else(|| AttestError::Invalid("attestation has no signature".into()))?;
    let payload = signature_payload(attestation)?;
    signing::verify(&payload, signature).map_err(AttestError::Invalid)
}

pub fn canonical_json<T: Serialize>(value: &T) -> Result<String, AttestError> {
    serde_json::to_string_pretty(value).map_err(|error| AttestError::Invalid(error.to_string()))
}

pub fn compact_json<T: Serialize>(value: &T) -> Result<String, AttestError> {
    serde_json::to_string(value).map_err(|error| AttestError::Invalid(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest {
            name: "demo".into(),
            environment_allowlist: vec!["SOURCE_DATE_EPOCH".into()],
            environment: BTreeMap::from([("SOURCE_DATE_EPOCH".into(), serde_json::json!(123))]),
            build_inputs: BTreeMap::from([("timestamp".into(), serde_json::json!(100))]),
            volatile_fields: vec!["/build_inputs/timestamp".into()],
            ..Manifest::default()
        }
    }

    #[test]
    fn volatile_metadata_is_excluded_but_reported() {
        let left = manifest();
        let mut right = manifest();
        right
            .build_inputs
            .insert("timestamp".into(), serde_json::json!(999));
        assert_eq!(
            canonical_manifest_sha256(&left).unwrap(),
            canonical_manifest_sha256(&right).unwrap()
        );
        let left = create_attestation(left, None, None).unwrap();
        let right = create_attestation(right, None, None).unwrap();
        assert_eq!(left.omitted_fields, vec!["/build_inputs/timestamp"]);
        assert_eq!(left.manifest_sha256, right.manifest_sha256);
    }

    #[test]
    fn content_sections_cannot_be_omitted_as_volatile() {
        let mut manifest = Manifest::default();
        manifest.volatile_fields.push("/artifacts/0/sha256".into());
        assert!(validate_manifest(&manifest).is_err());
    }
}
