use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_PARTS: u32 = 10_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub bucket: String,
    pub key: String,
    pub upload_id: String,
    pub created_at: u64,
    pub parts: Vec<ManifestPart>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ManifestPart { pub number: u32, pub size: u64, pub checksum: String }

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RemoteUpload {
    pub bucket: String,
    pub key: String,
    pub upload_id: String,
    pub initiated_at: u64,
    #[serde(default)]
    pub parts: Vec<RemotePart>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RemotePart { pub number: u32, pub size: u64, pub checksum: String }

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum Action {
    ResumePart { number: u32, size: u64, checksum: String },
    AbortUpload { upload_id: String },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PlannedAction { pub action: Action, pub idempotency_key: String, pub preconditions: Vec<String> }

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Conflict { pub code: String, pub upload_id: String, pub part_number: Option<u32>, pub detail: String }

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Plan { pub actions: Vec<PlannedAction>, pub conflicts: Vec<Conflict>, pub orphaned_uploads: Vec<String> }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcileError(pub String);
impl std::fmt::Display for ReconcileError { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for ReconcileError {}

fn valid_checksum(value: &str) -> bool { value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) }

fn validate_parts<'a>(parts: impl IntoIterator<Item = (&'a u32, &'a u64, &'a String)>) -> Result<(), ReconcileError> {
    let mut seen = BTreeSet::new();
    for (number, size, checksum) in parts {
        if *number == 0 || *number > MAX_PARTS { return Err(ReconcileError(format!("part number {number} outside 1..={MAX_PARTS}"))); }
        if *size == 0 { return Err(ReconcileError(format!("part {number} has zero size"))); }
        if !valid_checksum(checksum) { return Err(ReconcileError(format!("part {number} checksum must be 64 hexadecimal characters"))); }
        if !seen.insert(*number) { return Err(ReconcileError(format!("duplicate part number {number}"))); }
    }
    Ok(())
}

impl Manifest {
    pub fn validate(&self) -> Result<(), ReconcileError> {
        if self.bucket.is_empty() || self.key.is_empty() || self.upload_id.is_empty() { return Err(ReconcileError("bucket, key, and upload_id must be nonempty".into())); }
        validate_parts(self.parts.iter().map(|p| (&p.number, &p.size, &p.checksum)))
    }
}

impl RemoteUpload {
    pub fn validate(&self) -> Result<(), ReconcileError> {
        if self.bucket.is_empty() || self.key.is_empty() || self.upload_id.is_empty() { return Err(ReconcileError("bucket, key, and upload_id must be nonempty".into())); }
        validate_parts(self.parts.iter().map(|p| (&p.number, &p.size, &p.checksum)))
    }
}

fn action_key(action: &Action, bucket: &str, key: &str, upload_id: &str) -> String {
    let bytes = serde_json::to_vec(&(bucket, key, upload_id, action)).expect("serializable action");
    format!("sha256:{}", Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect::<String>())
}

fn planned(action: Action, bucket: &str, key: &str, upload_id: &str, preconditions: Vec<String>) -> PlannedAction {
    PlannedAction { idempotency_key: action_key(&action, bucket, key, upload_id), action, preconditions }
}

/// Create a deterministic plan. Abort actions require a unique, strictly stale remote identity.
pub fn reconcile(manifest: &Manifest, remote: &[RemoteUpload], stale_before: u64) -> Result<Plan, ReconcileError> {
    manifest.validate()?;
    for upload in remote { upload.validate()?; }
    let mut conflicts = Vec::new();
    let mut matching = Vec::new();
    let mut identity_counts = BTreeMap::<(String, String, String), usize>::new();
    for upload in remote {
        *identity_counts.entry((upload.bucket.clone(), upload.key.clone(), upload.upload_id.clone())).or_default() += 1;
        if upload.upload_id == manifest.upload_id { matching.push(upload); }
    }
    if matching.len() > 1 {
        conflicts.push(Conflict { code: "duplicate_upload_identity".into(), upload_id: manifest.upload_id.clone(), part_number: None, detail: "remote listing contains duplicate upload identities".into() });
        return Ok(Plan { actions: vec![], conflicts, orphaned_uploads: vec![] });
    }
    let mut actions = Vec::new();
    let mut orphaned_uploads = Vec::new();
    if let Some(upload) = matching.first() {
        if upload.bucket != manifest.bucket || upload.key != manifest.key || upload.initiated_at != manifest.created_at {
            conflicts.push(Conflict { code: "upload_metadata_conflict".into(), upload_id: manifest.upload_id.clone(), part_number: None, detail: "bucket, key, or initiation time differs from manifest".into() });
        } else {
            let expected: BTreeMap<_, _> = manifest.parts.iter().map(|p| (p.number, p)).collect();
            let actual: BTreeMap<_, _> = upload.parts.iter().map(|p| (p.number, p)).collect();
            for (number, part) in &actual {
                match expected.get(number) {
                    Some(want) if want.size == part.size && want.checksum.eq_ignore_ascii_case(&part.checksum) => {}
                    Some(_) => conflicts.push(Conflict { code: "part_metadata_conflict".into(), upload_id: upload.upload_id.clone(), part_number: Some(*number), detail: "remote size or checksum differs from manifest".into() }),
                    None => conflicts.push(Conflict { code: "unmanifested_remote_part".into(), upload_id: upload.upload_id.clone(), part_number: Some(*number), detail: "remote part is absent from manifest".into() }),
                }
            }
            for (number, part) in &expected {
                if !actual.contains_key(number) && !conflicts.iter().any(|c| c.upload_id == upload.upload_id && c.part_number == Some(*number)) {
                    actions.push(planned(Action::ResumePart { number: *number, size: part.size, checksum: part.checksum.to_ascii_lowercase() }, &manifest.bucket, &manifest.key, &manifest.upload_id, vec![format!("upload {} still exists", manifest.upload_id), format!("part {number} remains absent")]));
                }
            }
        }
    } else {
        conflicts.push(Conflict { code: "manifest_upload_missing".into(), upload_id: manifest.upload_id.clone(), part_number: None, detail: "manifest upload is not present remotely".into() });
    }
    for upload in remote {
        if upload.upload_id == manifest.upload_id { continue; }
        orphaned_uploads.push(upload.upload_id.clone());
        if upload.initiated_at < stale_before && identity_counts.get(&(upload.bucket.clone(), upload.key.clone(), upload.upload_id.clone())) == Some(&1) {
            actions.push(planned(Action::AbortUpload { upload_id: upload.upload_id.clone() }, &upload.bucket, &upload.key, &upload.upload_id, vec![format!("upload age is strictly older than {stale_before}"), "upload identity is unique in the listing".into(), "upload has no local manifest".into()]));
        } else if upload.initiated_at < stale_before {
            conflicts.push(Conflict { code: "unsafe_abort_candidate".into(), upload_id: upload.upload_id.clone(), part_number: None, detail: "stale upload identity is duplicated; abort refused".into() });
        }
    }
    actions.sort_by(|a,b| a.idempotency_key.cmp(&b.idempotency_key));
    conflicts.sort_by(|a,b| (&a.upload_id, &a.part_number, &a.code).cmp(&(&b.upload_id, &b.part_number, &b.code)));
    orphaned_uploads.sort();
    Ok(Plan { actions, conflicts, orphaned_uploads })
}
