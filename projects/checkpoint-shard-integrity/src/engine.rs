use crate::{analyze_coverage, Assignment, CoverageFinding, Manifest, Shard};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

const MAX_CONCURRENCY: usize = 256;
const MAX_BUFFER_BYTES: usize = 64 * 1024 * 1024;

struct ActiveRead<'a>(&'a AtomicUsize);

impl Drop for ActiveRead<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IoErrorClass {
    Missing,
    PermissionDenied,
    Truncated,
    InvalidInput,
    Other,
}

impl IoErrorClass {
    fn classify(error: &io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::Missing,
            io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            io::ErrorKind::UnexpectedEof => Self::Truncated,
            io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => Self::InvalidInput,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FindingStage {
    Content,
    Io,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct VerificationFinding {
    pub code: String,
    pub stage: FindingStage,
    pub shard: Option<String>,
    pub tensor: Option<String>,
    pub offset: Option<u64>,
    pub length: Option<u64>,
    pub io_error_class: Option<IoErrorClass>,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ShardStatus {
    Verified,
    Failed,
    Partial,
    Unavailable,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ShardVerification {
    pub shard: String,
    pub status: ShardStatus,
    pub declared_size_bytes: u64,
    pub actual_size_bytes: Option<u64>,
    pub whole_sha256_match: Option<bool>,
    pub ranges_checked: usize,
    pub ranges_verified: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct VerificationSummary {
    /// `verified` means every shard and assignment digest was read and matched.
    pub content_verification: String,
    pub shards_total: usize,
    pub shards_verified: usize,
    pub shards_failed: usize,
    pub shards_partial: usize,
    pub shards_unavailable: usize,
    pub coverage_findings: usize,
    pub content_findings: usize,
    pub io_findings: usize,
    pub concurrency_limit: usize,
    pub peak_concurrent_shard_workers: usize,
    pub buffer_bytes_per_read: usize,
    pub maximum_io_buffer_bytes: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct VerificationReport {
    pub format_version: u32,
    pub summary: VerificationSummary,
    /// These findings inspect manifest metadata and do not claim that payloads were read.
    pub coverage_findings: Vec<CoverageFinding>,
    /// These findings result from reading shard bytes.
    pub verification_findings: Vec<VerificationFinding>,
    pub shards: Vec<ShardVerification>,
}

#[derive(Clone, Copy, Debug)]
pub struct VerificationOptions {
    pub concurrency: usize,
    pub buffer_bytes: usize,
}

impl Default for VerificationOptions {
    fn default() -> Self {
        Self {
            concurrency: 4,
            buffer_bytes: 64 * 1024,
        }
    }
}

impl VerificationOptions {
    fn validate(self) -> Result<Self, String> {
        if self.concurrency == 0 || self.concurrency > MAX_CONCURRENCY {
            return Err(format!(
                "concurrency must be between 1 and {MAX_CONCURRENCY}"
            ));
        }
        if self.buffer_bytes == 0 {
            return Err("buffer_bytes must be positive".into());
        }
        let max_io_buffer_bytes =
            self.concurrency
                .checked_mul(self.buffer_bytes)
                .ok_or_else(|| {
                    "concurrency and buffer_bytes overflow the I/O memory budget".to_owned()
                })?;
        if max_io_buffer_bytes > MAX_BUFFER_BYTES {
            return Err(format!(
                "concurrency × buffer_bytes may not exceed {MAX_BUFFER_BYTES} bytes"
            ));
        }
        Ok(self)
    }
}

struct WorkerResult {
    shard: ShardVerification,
    findings: Vec<VerificationFinding>,
}

/// Verify shard digests and assigned byte-range digests with at most `concurrency`
/// shard readers and `concurrency * buffer_bytes` of I/O buffers.
pub fn verify(
    manifest: &Manifest,
    shard_root: &Path,
    options: VerificationOptions,
) -> Result<VerificationReport, String> {
    manifest.validate().map_err(|error| error.to_string())?;
    let options = options.validate()?;
    let coverage_findings = analyze_coverage(manifest);

    let mut shards: Vec<&Shard> = manifest.shards.iter().collect();
    shards.sort_by(|left, right| left.id.cmp(&right.id));
    let mut assignment_groups: std::collections::BTreeMap<&str, Vec<&Assignment>> =
        std::collections::BTreeMap::new();
    for assignment in &manifest.assignments {
        assignment_groups
            .entry(assignment.shard.as_str())
            .or_default()
            .push(assignment);
    }
    for assignments in assignment_groups.values_mut() {
        assignments.sort_by(|left, right| {
            (
                left.shard_offset,
                &left.tensor,
                left.tensor_offset,
                left.length,
            )
                .cmp(&(
                    right.shard_offset,
                    &right.tensor,
                    right.tensor_offset,
                    right.length,
                ))
        });
    }

    let mut completed = Vec::with_capacity(shards.len());
    let active_reads = AtomicUsize::new(0);
    let peak_reads = AtomicUsize::new(0);
    for batch in shards.chunks(options.concurrency) {
        let mut batch_results = thread::scope(|scope| {
            let handles: Vec<_> = batch
                .iter()
                .map(|shard| {
                    let assignments = assignment_groups
                        .get(shard.id.as_str())
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let root = shard_root;
                    let active = &active_reads;
                    let peak = &peak_reads;
                    scope.spawn(move || {
                        let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(current, Ordering::SeqCst);
                        let _active_read = ActiveRead(active);
                        verify_one_shard(shard, assignments, root, options)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle.join().unwrap_or_else(|_| WorkerResult {
                        shard: ShardVerification {
                            shard: "unknown".into(),
                            status: ShardStatus::Unavailable,
                            declared_size_bytes: 0,
                            actual_size_bytes: None,
                            whole_sha256_match: None,
                            ranges_checked: 0,
                            ranges_verified: 0,
                        },
                        findings: vec![VerificationFinding {
                            code: "worker_panicked".into(),
                            stage: FindingStage::Io,
                            shard: None,
                            tensor: None,
                            offset: None,
                            length: None,
                            io_error_class: Some(IoErrorClass::Other),
                            detail: "shard verification worker panicked".into(),
                        }],
                    })
                })
                .collect::<Vec<_>>()
        });
        completed.append(&mut batch_results);
    }
    completed.sort_by(|left, right| left.shard.shard.cmp(&right.shard.shard));

    let mut verification_findings = Vec::new();
    let mut shard_results = Vec::with_capacity(completed.len());
    for result in completed {
        shard_results.push(result.shard);
        verification_findings.extend(result.findings);
    }
    verification_findings.sort_by(|left, right| {
        (
            &left.shard,
            &left.tensor,
            left.offset,
            &left.code,
            &left.detail,
        )
            .cmp(&(
                &right.shard,
                &right.tensor,
                right.offset,
                &right.code,
                &right.detail,
            ))
    });

    let shards_verified = shard_results
        .iter()
        .filter(|shard| shard.status == ShardStatus::Verified)
        .count();
    let shards_failed = shard_results
        .iter()
        .filter(|shard| shard.status == ShardStatus::Failed)
        .count();
    let shards_partial = shard_results
        .iter()
        .filter(|shard| shard.status == ShardStatus::Partial)
        .count();
    let shards_unavailable = shard_results
        .iter()
        .filter(|shard| shard.status == ShardStatus::Unavailable)
        .count();
    let content_verification =
        if !shard_results.is_empty() && shards_verified == shard_results.len() {
            "verified"
        } else if shards_verified == 0 {
            "not_verified"
        } else {
            "partial"
        }
        .to_owned();
    let io_findings = verification_findings
        .iter()
        .filter(|finding| finding.stage == FindingStage::Io)
        .count();
    let content_findings = verification_findings.len() - io_findings;
    Ok(VerificationReport {
        format_version: 1,
        summary: VerificationSummary {
            content_verification,
            shards_total: shard_results.len(),
            shards_verified,
            shards_failed,
            shards_partial,
            shards_unavailable,
            coverage_findings: coverage_findings.len(),
            content_findings,
            io_findings,
            concurrency_limit: options.concurrency,
            peak_concurrent_shard_workers: peak_reads.load(Ordering::SeqCst),
            buffer_bytes_per_read: options.buffer_bytes,
            maximum_io_buffer_bytes: options.concurrency.saturating_mul(options.buffer_bytes),
        },
        coverage_findings,
        verification_findings,
        shards: shard_results,
    })
}

fn verify_one_shard(
    shard: &Shard,
    assignments: &[&Assignment],
    shard_root: &Path,
    options: VerificationOptions,
) -> WorkerResult {
    let mut result = ShardVerification {
        shard: shard.id.clone(),
        status: ShardStatus::Unavailable,
        declared_size_bytes: shard.size_bytes,
        actual_size_bytes: None,
        whole_sha256_match: None,
        ranges_checked: 0,
        ranges_verified: 0,
    };
    let mut findings = Vec::new();
    let path = match resolve_shard_path(shard_root, &shard.path) {
        Ok(path) => path,
        Err(error) => {
            let code = if error.kind() == io::ErrorKind::InvalidInput {
                "unsafe_shard_path"
            } else {
                "shard_open_error"
            };
            findings.push(io_finding(
                code,
                shard,
                None,
                None,
                IoErrorClass::classify(&error),
                format!("could not resolve shard below configured root: {error}"),
            ));
            return WorkerResult {
                shard: result,
                findings,
            };
        }
    };
    let mut file = match File::open(&path) {
        Ok(file) => file,
        Err(error) => {
            findings.push(io_finding(
                "shard_open_error",
                shard,
                None,
                None,
                IoErrorClass::classify(&error),
                format!("could not open shard: {error}"),
            ));
            return WorkerResult {
                shard: result,
                findings,
            };
        }
    };
    let actual_size = match file.metadata() {
        Ok(metadata) if metadata.is_file() => metadata.len(),
        Ok(_) => {
            findings.push(io_finding(
                "shard_not_regular_file",
                shard,
                None,
                None,
                IoErrorClass::InvalidInput,
                "shard path is not a regular file".into(),
            ));
            return WorkerResult {
                shard: result,
                findings,
            };
        }
        Err(error) => {
            findings.push(io_finding(
                "shard_metadata_error",
                shard,
                None,
                None,
                IoErrorClass::classify(&error),
                format!("could not read shard metadata: {error}"),
            ));
            return WorkerResult {
                shard: result,
                findings,
            };
        }
    };
    result.actual_size_bytes = Some(actual_size);

    if actual_size != shard.size_bytes {
        result.status = ShardStatus::Partial;
        let truncated = actual_size < shard.size_bytes;
        findings.push(VerificationFinding {
            code: if truncated {
                "shard_truncated"
            } else {
                "shard_size_mismatch"
            }
            .into(),
            stage: if truncated {
                FindingStage::Io
            } else {
                FindingStage::Content
            },
            shard: Some(shard.id.clone()),
            tensor: None,
            offset: None,
            length: None,
            io_error_class: truncated.then_some(IoErrorClass::Truncated),
            detail: format!(
                "shard length is {actual_size} bytes; manifest declares {} bytes",
                shard.size_bytes
            ),
        });
    } else {
        match hash_whole_shard(&mut file, shard.size_bytes, options.buffer_bytes) {
            Ok(digest) => {
                let matches = digest == shard.sha256;
                result.whole_sha256_match = Some(matches);
                if matches {
                    result.status = ShardStatus::Verified;
                } else {
                    result.status = ShardStatus::Failed;
                    findings.push(content_finding(
                        "shard_digest_mismatch",
                        shard,
                        None,
                        None,
                        format!("whole-shard SHA-256 is {digest}, expected {}", shard.sha256),
                    ));
                }
            }
            Err(error) => {
                let class = IoErrorClass::classify(&error);
                result.status = if class == IoErrorClass::Truncated {
                    ShardStatus::Partial
                } else {
                    ShardStatus::Unavailable
                };
                findings.push(io_finding(
                    "shard_read_error",
                    shard,
                    None,
                    None,
                    class,
                    format!("could not stream whole shard: {error}"),
                ));
            }
        }
    }

    let mut buffer = vec![0_u8; options.buffer_bytes];
    for assignment in assignments {
        let Some(end) = assignment.shard_offset.checked_add(assignment.length) else {
            continue;
        };
        if end > shard.size_bytes {
            continue; // Reported as a metadata coverage finding.
        }
        if end > actual_size {
            findings.push(VerificationFinding {
                code: "range_truncated".into(),
                stage: FindingStage::Io,
                shard: Some(shard.id.clone()),
                tensor: Some(assignment.tensor.clone()),
                offset: Some(assignment.shard_offset),
                length: Some(assignment.length),
                io_error_class: Some(IoErrorClass::Truncated),
                detail: format!(
                    "assigned range ends at byte {end}, beyond the available {actual_size} bytes"
                ),
            });
            continue;
        }
        result.ranges_checked += 1;
        match hash_range(
            &mut file,
            assignment.shard_offset,
            assignment.length,
            &mut buffer,
        ) {
            Ok(digest) if digest == assignment.sha256 => result.ranges_verified += 1,
            Ok(digest) => {
                if result.status == ShardStatus::Verified {
                    result.status = ShardStatus::Failed;
                }
                findings.push(VerificationFinding {
                    code: "range_digest_mismatch".into(),
                    stage: FindingStage::Content,
                    shard: Some(shard.id.clone()),
                    tensor: Some(assignment.tensor.clone()),
                    offset: Some(assignment.shard_offset),
                    length: Some(assignment.length),
                    io_error_class: None,
                    detail: format!("range SHA-256 is {digest}, expected {}", assignment.sha256),
                });
            }
            Err(error) => {
                let class = IoErrorClass::classify(&error);
                if result.status == ShardStatus::Verified {
                    result.status = if class == IoErrorClass::Truncated {
                        ShardStatus::Partial
                    } else {
                        ShardStatus::Unavailable
                    };
                }
                findings.push(io_finding(
                    "range_read_error",
                    shard,
                    Some(assignment),
                    Some(assignment.length),
                    class,
                    format!("could not read assigned byte range: {error}"),
                ));
            }
        }
    }

    if result.status == ShardStatus::Verified
        && result.ranges_verified
            != assignments
                .iter()
                .filter(|assignment| {
                    assignment
                        .shard_offset
                        .checked_add(assignment.length)
                        .is_some_and(|end| end <= shard.size_bytes)
                })
                .count()
    {
        result.status = ShardStatus::Partial;
    }
    WorkerResult {
        shard: result,
        findings,
    }
}

/// Resolve only regular shard files below the configured root. Checking with
/// `symlink_metadata` before opening prevents symlink escapes and avoids
/// blocking on FIFO/device paths before the regular-file check.
fn resolve_shard_path(root: &Path, relative: &Path) -> io::Result<std::path::PathBuf> {
    let canonical_root = root.canonicalize()?;
    let mut candidate = canonical_root.clone();
    let components: Vec<_> = relative.components().collect();
    for (index, component) in components.iter().enumerate() {
        let std::path::Component::Normal(name) = component else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "shard path contains a non-normal component",
            ));
        };
        candidate.push(name);
        let metadata = std::fs::symlink_metadata(&candidate)?;
        if metadata.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "shard path contains a symbolic link",
            ));
        }
        let is_last = index + 1 == components.len();
        if (!is_last && !metadata.is_dir()) || (is_last && !metadata.is_file()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                if is_last {
                    "shard path is not a regular file"
                } else {
                    "shard path component is not a directory"
                },
            ));
        }
    }
    let canonical_candidate = candidate.canonicalize()?;
    if !canonical_candidate.starts_with(&canonical_root) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "resolved shard path escapes the configured root",
        ));
    }
    Ok(canonical_candidate)
}

fn hash_whole_shard(
    file: &mut File,
    expected_bytes: u64,
    buffer_bytes: usize,
) -> io::Result<String> {
    file.seek(SeekFrom::Start(0))?;
    let mut buffer = vec![0_u8; buffer_bytes];
    let mut hasher = Sha256::new();
    let mut remaining = expected_bytes;
    while remaining > 0 {
        let read_size = buffer.len().min(remaining.min(usize::MAX as u64) as usize);
        let read = file.read(&mut buffer[..read_size])?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "file ended before the declared shard length",
            ));
        }
        hasher.update(&buffer[..read]);
        remaining -= read as u64;
    }
    // Detect growth after metadata without reading arbitrarily far beyond the declaration.
    let mut trailing = [0_u8; 1];
    if file.read(&mut trailing)? != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file grew beyond its declared shard length while being read",
        ));
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn hash_range(file: &mut File, offset: u64, length: u64, buffer: &mut [u8]) -> io::Result<String> {
    file.seek(SeekFrom::Start(offset))?;
    let mut hasher = Sha256::new();
    let mut remaining = length;
    while remaining > 0 {
        let read_size = buffer.len().min(remaining.min(usize::MAX as u64) as usize);
        let read = file.read(&mut buffer[..read_size])?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "file ended inside an assigned byte range",
            ));
        }
        hasher.update(&buffer[..read]);
        remaining -= read as u64;
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn content_finding(
    code: &str,
    shard: &Shard,
    assignment: Option<&Assignment>,
    length: Option<u64>,
    detail: String,
) -> VerificationFinding {
    VerificationFinding {
        code: code.into(),
        stage: FindingStage::Content,
        shard: Some(shard.id.clone()),
        tensor: assignment.map(|assignment| assignment.tensor.clone()),
        offset: assignment.map(|assignment| assignment.shard_offset),
        length,
        io_error_class: None,
        detail,
    }
}

fn io_finding(
    code: &str,
    shard: &Shard,
    assignment: Option<&Assignment>,
    length: Option<u64>,
    class: IoErrorClass,
    detail: String,
) -> VerificationFinding {
    VerificationFinding {
        code: code.into(),
        stage: FindingStage::Io,
        shard: Some(shard.id.clone()),
        tensor: assignment.map(|assignment| assignment.tensor.clone()),
        offset: assignment.map(|assignment| assignment.shard_offset),
        length,
        io_error_class: Some(class),
        detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{Assignment, Tensor};
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn temp_dir() -> std::path::PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("checkpoint-shard-integrity-{nonce}"));
        fs::create_dir_all(&path).expect("create test directory");
        path
    }

    fn digest(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn manifest(path: PathBuf, data: &[u8], declared_size: u64) -> Manifest {
        Manifest {
            format_version: 1,
            shards: vec![Shard {
                id: "s0".into(),
                path,
                size_bytes: declared_size,
                sha256: digest(data),
            }],
            tensors: vec![Tensor {
                name: "weights".into(),
                size_bytes: data.len() as u64,
            }],
            assignments: vec![Assignment {
                tensor: "weights".into(),
                tensor_offset: 0,
                shard: "s0".into(),
                shard_offset: 0,
                length: data.len() as u64,
                sha256: digest(data),
            }],
        }
    }

    #[test]
    fn streams_a_valid_shard_with_configured_buffer() {
        let root = temp_dir();
        let bytes = b"checkpoint-bytes";
        fs::write(root.join("shard.bin"), bytes).expect("write shard");
        let report = verify(
            &manifest(PathBuf::from("shard.bin"), bytes, bytes.len() as u64),
            &root,
            VerificationOptions {
                concurrency: 1,
                buffer_bytes: 3,
            },
        )
        .expect("verify");
        assert_eq!(report.summary.content_verification, "verified");
        assert_eq!(report.shards[0].ranges_verified, 1);
        assert!(report.verification_findings.is_empty());
        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn detects_a_corrupt_whole_shard_digest() {
        let root = temp_dir();
        let bytes = b"checkpoint-bytes";
        fs::write(root.join("shard.bin"), bytes).expect("write shard");
        let mut manifest = manifest(PathBuf::from("shard.bin"), bytes, bytes.len() as u64);
        manifest.shards[0].sha256 = "0".repeat(64);
        let report = verify(
            &manifest,
            &root,
            VerificationOptions {
                concurrency: 1,
                buffer_bytes: 3,
            },
        )
        .expect("verify");
        assert_eq!(report.shards[0].status, ShardStatus::Failed);
        assert!(report
            .verification_findings
            .iter()
            .any(|finding| finding.code == "shard_digest_mismatch"));
        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn classifies_missing_and_truncated_shards() {
        let root = temp_dir();
        let missing = verify(
            &manifest(PathBuf::from("missing.bin"), b"abc", 3),
            &root,
            VerificationOptions {
                concurrency: 1,
                buffer_bytes: 2,
            },
        )
        .expect("verify missing");
        assert_eq!(
            missing.verification_findings[0].io_error_class,
            Some(IoErrorClass::Missing)
        );

        fs::write(root.join("short.bin"), b"ab").expect("write short shard");
        let truncated = verify(
            &manifest(PathBuf::from("short.bin"), b"abc", 3),
            &root,
            VerificationOptions {
                concurrency: 1,
                buffer_bytes: 2,
            },
        )
        .expect("verify truncated");
        assert!(truncated
            .verification_findings
            .iter()
            .any(|finding| finding.code == "shard_truncated"));
        assert_eq!(truncated.shards[0].status, ShardStatus::Partial);
        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn rejects_unbounded_buffer_budget() {
        let error = VerificationOptions {
            concurrency: 2,
            buffer_bytes: 64 * 1024 * 1024,
        }
        .validate()
        .expect_err("over budget must fail");
        assert!(error.contains("may not exceed"));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_shards_outside_the_root() {
        use std::os::unix::fs::symlink;

        let root = temp_dir();
        let outside = root.with_extension("external-shard");
        let bytes = b"outside";
        fs::write(&outside, bytes).expect("write external shard");
        symlink(&outside, root.join("linked.bin")).expect("create shard symlink");
        let report = verify(
            &manifest(PathBuf::from("linked.bin"), bytes, bytes.len() as u64),
            &root,
            VerificationOptions {
                concurrency: 1,
                buffer_bytes: 2,
            },
        )
        .expect("verification report");
        assert_eq!(report.shards[0].status, ShardStatus::Unavailable);
        assert!(report
            .verification_findings
            .iter()
            .any(|finding| finding.code == "unsafe_shard_path"));
        fs::remove_file(outside).expect("remove external shard");
        fs::remove_dir_all(root).expect("remove test directory");
    }
}
