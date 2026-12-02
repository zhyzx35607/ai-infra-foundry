use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

pub const MANIFEST_VERSION: u32 = 1;
pub const MAX_MANIFEST_BYTES: usize = 1_048_576;
pub const MAX_SHARDS: usize = 16_384;
pub const MAX_MIRRORS_PER_SHARD: usize = 32;
pub const MAX_TOTAL_BYTES: u64 = 1_u64 << 60;
pub const MAX_STRING_BYTES: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    pub model: String,
    pub shards: Vec<Shard>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Shard {
    pub id: String,
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub mirrors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InventoryStatus {
    Present,
    Missing,
    SizeMismatch { expected: u64, actual: u64 },
    DigestMismatch,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InventoryEntry {
    pub id: String,
    pub status: InventoryStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FetchTask {
    pub id: String,
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub mirrors: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlannerState {
    pub completed: BTreeSet<String>,
    pub unavailable_mirrors: BTreeSet<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FetchPlan {
    pub manifest_digest: String,
    pub budget_bytes: u64,
    pub concurrency: usize,
    pub tasks: Vec<FetchTask>,
    pub deferred: Vec<String>,
    pub state: PlannerState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannerError(pub String);
impl std::fmt::Display for PlannerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PlannerError {}

fn err(message: impl Into<String>) -> PlannerError {
    PlannerError(message.into())
}

pub fn parse_manifest(raw: &[u8]) -> Result<Manifest, PlannerError> {
    if raw.len() > MAX_MANIFEST_BYTES {
        return Err(err(format!("manifest exceeds {MAX_MANIFEST_BYTES} bytes")));
    }
    let manifest: Manifest =
        serde_json::from_slice(raw).map_err(|e| err(format!("invalid manifest: {e}")))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

pub fn validate_manifest(manifest: &Manifest) -> Result<(), PlannerError> {
    if manifest.version != MANIFEST_VERSION {
        return Err(err(format!(
            "unsupported manifest version {}",
            manifest.version
        )));
    }
    check_string("model", &manifest.model)?;
    if manifest.model.trim().is_empty() {
        return Err(err("model must not be empty"));
    }
    if manifest.shards.is_empty() || manifest.shards.len() > MAX_SHARDS {
        return Err(err(format!("shards must contain 1..={MAX_SHARDS} entries")));
    }
    let mut ids = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let mut total = 0_u64;
    for shard in &manifest.shards {
        check_string("shard id", &shard.id)?;
        if shard.id.trim().is_empty() || !ids.insert(&shard.id) {
            return Err(err(format!("empty or duplicate shard id {:?}", shard.id)));
        }
        validate_relative_path(&shard.path)?;
        if !paths.insert(&shard.path) {
            return Err(err(format!("duplicate shard path {:?}", shard.path)));
        }
        if shard.size == 0 {
            return Err(err(format!("shard {} has zero size", shard.id)));
        }
        total = total
            .checked_add(shard.size)
            .ok_or_else(|| err("total shard size overflow"))?;
        if total > MAX_TOTAL_BYTES {
            return Err(err(format!(
                "total shard size exceeds {MAX_TOTAL_BYTES} bytes"
            )));
        }
        if shard.sha256.len() != 64 || !shard.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(err(format!(
                "shard {} sha256 must be 64 hexadecimal characters",
                shard.id
            )));
        }
        if shard.mirrors.is_empty() || shard.mirrors.len() > MAX_MIRRORS_PER_SHARD {
            return Err(err(format!(
                "shard {} must have 1..={MAX_MIRRORS_PER_SHARD} mirrors",
                shard.id
            )));
        }
        let mut mirrors = BTreeSet::new();
        for mirror in &shard.mirrors {
            check_string("mirror", mirror)?;
            if !(mirror.starts_with("https://") || mirror.starts_with("http://"))
                || mirror.chars().any(char::is_control)
            {
                return Err(err(format!("shard {} has invalid mirror URL", shard.id)));
            }
            if !mirrors.insert(mirror) {
                return Err(err(format!("shard {} has duplicate mirror", shard.id)));
            }
        }
    }
    Ok(())
}

fn check_string(label: &str, value: &str) -> Result<(), PlannerError> {
    if value.len() > MAX_STRING_BYTES || value.chars().any(char::is_control) {
        return Err(err(format!(
            "{label} exceeds string limits or contains control characters"
        )));
    }
    Ok(())
}

fn validate_relative_path(value: &str) -> Result<(), PlannerError> {
    check_string("shard path", value)?;
    let path = Path::new(value);
    if value.is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(err(format!("unsafe relative shard path {value:?}")));
    }
    Ok(())
}

pub fn reconcile(manifest: &Manifest, root: &Path) -> Result<Vec<InventoryEntry>, PlannerError> {
    validate_manifest(manifest)?;
    let mut entries = Vec::with_capacity(manifest.shards.len());
    for shard in &manifest.shards {
        let path = root.join(&shard.path);
        let status = match fs::metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => InventoryStatus::Missing,
            Err(e) => return Err(err(format!("cannot inspect {}: {e}", path.display()))),
            Ok(metadata) if !metadata.is_file() => {
                return Err(err(format!("{} is not a regular file", path.display())))
            }
            Ok(metadata) if metadata.len() != shard.size => InventoryStatus::SizeMismatch {
                expected: shard.size,
                actual: metadata.len(),
            },
            Ok(_) => {
                let bytes = fs::read(&path)
                    .map_err(|e| err(format!("cannot read {}: {e}", path.display())))?;
                if sha256(&bytes) == shard.sha256.to_ascii_lowercase() {
                    InventoryStatus::Present
                } else {
                    InventoryStatus::DigestMismatch
                }
            }
        };
        entries.push(InventoryEntry {
            id: shard.id.clone(),
            status,
        });
    }
    Ok(entries)
}

pub fn plan(
    manifest: &Manifest,
    inventory: &[InventoryEntry],
    budget_bytes: u64,
    concurrency: usize,
    mut state: PlannerState,
) -> Result<FetchPlan, PlannerError> {
    validate_manifest(manifest)?;
    if concurrency == 0 {
        return Err(err("concurrency must be positive"));
    }
    if inventory.len() != manifest.shards.len() {
        return Err(err("inventory does not cover every manifest shard"));
    }
    let by_id: BTreeMap<_, _> = inventory
        .iter()
        .map(|e| (e.id.as_str(), &e.status))
        .collect();
    if by_id.len() != inventory.len()
        || manifest
            .shards
            .iter()
            .any(|s| !by_id.contains_key(s.id.as_str()))
    {
        return Err(err("inventory ids must match manifest shard ids exactly"));
    }
    let mut candidates = manifest
        .shards
        .iter()
        .filter(|shard| {
            !state.completed.contains(&shard.id)
                && !matches!(by_id[shard.id.as_str()], InventoryStatus::Present)
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|a, b| {
        priority(by_id[b.id.as_str()])
            .cmp(&priority(by_id[a.id.as_str()]))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut remaining = budget_bytes;
    let mut tasks = Vec::new();
    let mut deferred = Vec::new();
    for shard in candidates {
        if shard.size > remaining {
            deferred.push(shard.id.clone());
            continue;
        }
        let mirrors = shard
            .mirrors
            .iter()
            .filter(|m| !state.unavailable_mirrors.contains(*m))
            .cloned()
            .collect::<Vec<_>>();
        if mirrors.is_empty() {
            deferred.push(shard.id.clone());
            continue;
        }
        remaining -= shard.size;
        tasks.push(FetchTask {
            id: shard.id.clone(),
            path: shard.path.clone(),
            size: shard.size,
            sha256: shard.sha256.to_ascii_lowercase(),
            mirrors,
        });
    }
    state
        .completed
        .retain(|id| manifest.shards.iter().any(|s| &s.id == id));
    let manifest_bytes =
        serde_json::to_vec(manifest).map_err(|e| err(format!("cannot encode manifest: {e}")))?;
    Ok(FetchPlan {
        manifest_digest: sha256(&manifest_bytes),
        budget_bytes,
        concurrency,
        tasks,
        deferred,
        state,
    })
}

fn priority(status: &InventoryStatus) -> u8 {
    match status {
        InventoryStatus::Missing => 3,
        InventoryStatus::DigestMismatch => 2,
        InventoryStatus::SizeMismatch { .. } => 1,
        InventoryStatus::Present => 0,
    }
}
fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn inventory_path(root: &Path, relative: &str) -> PathBuf {
    root.join(relative)
}
