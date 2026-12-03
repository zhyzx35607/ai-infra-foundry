//! Versioned, strictly validated checkpoint shard manifests.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Read;
use std::path::{Component, PathBuf};

/// The current on-disk manifest format.
pub const MANIFEST_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format_version: u32,
    pub shards: Vec<Shard>,
    pub tensors: Vec<Tensor>,
    pub assignments: Vec<Assignment>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Shard {
    pub id: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    /// Lowercase SHA-256 of the entire shard file.
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Tensor {
    pub name: String,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub tensor: String,
    /// Offset in the logical tensor, in bytes.
    pub tensor_offset: u64,
    pub shard: String,
    /// Offset in the shard file, in bytes.
    pub shard_offset: u64,
    pub length: u64,
    /// Lowercase SHA-256 of this assigned byte range.
    pub sha256: String,
}

#[derive(Debug)]
pub enum ManifestError {
    Json(serde_json::Error),
    Invalid(String),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(error) => write!(f, "invalid manifest JSON: {error}"),
            Self::Invalid(message) => write!(f, "invalid manifest: {message}"),
        }
    }
}

impl std::error::Error for ManifestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Json(error) => Some(error),
            Self::Invalid(_) => None,
        }
    }
}

impl Manifest {
    /// Read and validate one JSON manifest. The reader is not buffered or retained.
    pub fn from_reader<R: Read>(reader: R) -> Result<Self, ManifestError> {
        let manifest: Self = serde_json::from_reader(reader).map_err(ManifestError::Json)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Check every invariant that can be established from manifest metadata alone.
    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.format_version != MANIFEST_VERSION {
            return invalid(format!(
                "unsupported format_version {}; supported version is {MANIFEST_VERSION}",
                self.format_version
            ));
        }

        let mut shards = HashMap::with_capacity(self.shards.len());
        let mut shard_paths = HashSet::with_capacity(self.shards.len());
        for shard in &self.shards {
            require_nonempty("shard id", &shard.id)?;
            validate_digest(&shard.sha256, &format!("shard {} sha256", shard.id))?;
            if shard.size_bytes == 0 {
                return invalid(format!("shard {} has zero size_bytes", shard.id));
            }
            validate_relative_path(&shard.path, &shard.id)?;
            if shards.insert(shard.id.as_str(), shard).is_some() {
                return invalid(format!("duplicate shard id {:?}", shard.id));
            }
            if !shard_paths.insert(shard.path.as_path()) {
                return invalid(format!("duplicate shard path {:?}", shard.path));
            }
        }

        let mut tensors = HashMap::with_capacity(self.tensors.len());
        for tensor in &self.tensors {
            require_nonempty("tensor name", &tensor.name)?;
            if tensor.size_bytes == 0 {
                return invalid(format!("tensor {:?} has zero size_bytes", tensor.name));
            }
            if tensors.insert(tensor.name.as_str(), tensor).is_some() {
                return invalid(format!("duplicate tensor name {:?}", tensor.name));
            }
        }

        for (index, assignment) in self.assignments.iter().enumerate() {
            let context = format!("assignment {index}");
            if !tensors.contains_key(assignment.tensor.as_str()) {
                return invalid(format!(
                    "{context} references unknown tensor {:?}",
                    assignment.tensor
                ));
            }
            if !shards.contains_key(assignment.shard.as_str()) {
                return invalid(format!(
                    "{context} references unknown shard {:?}",
                    assignment.shard
                ));
            }
            if assignment.length == 0 {
                return invalid(format!("{context} has zero length"));
            }
            validate_digest(&assignment.sha256, &format!("{context} sha256"))?;

            assignment
                .tensor_offset
                .checked_add(assignment.length)
                .ok_or_else(|| {
                    ManifestError::Invalid(format!("{context} tensor range overflows u64"))
                })?;
            // A logical tensor range beyond its declared size is represented
            // for the coverage analyzer to report as out_of_range.
            assignment
                .shard_offset
                .checked_add(assignment.length)
                .ok_or_else(|| {
                    ManifestError::Invalid(format!("{context} shard range overflows u64"))
                })?;
            // A range that exceeds the declared shard size remains structurally
            // representable and is reported by coverage/verification as an
            // out-of-range finding instead of making the whole manifest unreadable.
        }

        Ok(())
    }
}

fn require_nonempty(kind: &str, value: &str) -> Result<(), ManifestError> {
    if value.trim().is_empty() {
        return invalid(format!("{kind} must not be empty"));
    }
    if value.contains('\0') {
        return invalid(format!("{kind} must not contain NUL"));
    }
    Ok(())
}

fn validate_digest(digest: &str, context: &str) -> Result<(), ManifestError> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return invalid(format!(
            "{context} must be 64 lowercase hexadecimal characters"
        ));
    }
    Ok(())
}

fn validate_relative_path(path: &std::path::Path, shard_id: &str) -> Result<(), ManifestError> {
    let text = path.to_str().ok_or_else(|| {
        ManifestError::Invalid(format!("shard {shard_id:?} path is not valid UTF-8"))
    })?;
    // Enforce a portable, normalized slash-separated path so a manifest cannot
    // change meaning when moved between Unix and Windows hosts.
    if text.is_empty()
        || text.contains('\\')
        || text.contains(':')
        || text
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return invalid(format!(
            "shard {shard_id:?} path must be normalized and relative"
        ));
    }
    if path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return invalid(format!(
            "shard {shard_id:?} path must be normalized and relative"
        ));
    }
    Ok(())
}

fn invalid<T>(message: String) -> Result<T, ManifestError> {
    Err(ManifestError::Invalid(message))
}

#[cfg(test)]
mod tests {
    use super::{Manifest, ManifestError};
    use std::io::Cursor;

    const VALID: &str = r#"{
      "format_version": 1,
      "shards": [{"id":"s0","path":"weights/part-0.bin","size_bytes":4,"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}],
      "tensors": [{"name":"layer.weight","size_bytes":4}],
      "assignments": [{"tensor":"layer.weight","tensor_offset":0,"shard":"s0","shard_offset":0,"length":4,"sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}]
    }"#;

    #[test]
    fn parses_a_valid_manifest_and_rejects_unknown_fields() {
        let manifest = Manifest::from_reader(Cursor::new(VALID)).unwrap();
        assert_eq!(manifest.assignments[0].length, 4);

        let with_extra = VALID.replace(
            "\"format_version\": 1",
            "\"format_version\": 1, \"extra\": true",
        );
        assert!(matches!(
            Manifest::from_reader(Cursor::new(with_extra)),
            Err(ManifestError::Json(_))
        ));
    }

    #[test]
    fn rejects_unsupported_version_unsafe_path_and_bad_digest() {
        let unsupported = VALID.replace("\"format_version\": 1", "\"format_version\": 2");
        assert!(Manifest::from_reader(Cursor::new(unsupported)).is_err());

        let unsafe_path = VALID.replace("weights/part-0.bin", "../part-0.bin");
        assert!(Manifest::from_reader(Cursor::new(unsafe_path)).is_err());

        let uppercase_digest = VALID.replace(&"a".repeat(64), &"A".repeat(64));
        assert!(Manifest::from_reader(Cursor::new(uppercase_digest)).is_err());
    }

    #[test]
    fn leaves_out_of_range_assignments_for_coverage_findings() {
        let out_of_bounds = VALID.replace("\"length\":4", "\"length\":5");
        let manifest = Manifest::from_reader(Cursor::new(out_of_bounds)).unwrap();
        let findings = crate::coverage::analyze_coverage(&manifest);
        assert!(findings
            .iter()
            .any(|finding| finding.code == "out_of_range"));
    }
}
