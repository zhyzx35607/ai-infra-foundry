use content_defined_pack::chunker::{ChunkConfig, Chunker};
use content_defined_pack::manifest::{ChunkRef, Manifest};
use content_defined_pack::store::ObjectStore;
use content_defined_pack::{read_manifest, restore_file, restore_to_bytes, snapshot_file};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Cursor, Write};
use std::path::{Path, PathBuf};

const DEFAULT_CONFIG: ChunkConfig = ChunkConfig {
    min_size: 2 * 1024,
    target_size: 8 * 1024,
    max_size: 32 * 1024,
};

#[derive(Debug)]
struct CliError(String);

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CliError {}

impl From<std::io::Error> for CliError {
    fn from(value: std::io::Error) -> Self {
        Self(value.to_string())
    }
}

impl From<String> for CliError {
    fn from(value: String) -> Self {
        Self(value)
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("content-defined-pack: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), CliError> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.first().map(String::as_str) {
        Some("snapshot") => command_snapshot(&arguments[1..]),
        Some("restore") => command_restore(&arguments[1..]),
        Some("inspect") => command_inspect(&arguments[1..]),
        Some("gc") => command_gc(&arguments[1..]),
        Some("generate") => command_generate(&arguments[1..]),
        Some("verify") => command_verify(&arguments[1..]),
        _ => Err(CliError(usage().into())),
    }
}

fn usage() -> &'static str {
    "usage: content-defined-pack snapshot STORE INPUT MANIFEST | restore STORE MANIFEST OUTPUT | inspect STORE MANIFEST | gc --dry-run STORE MANIFEST... | generate OUTPUT_DIR [--seed N] [--versions N] | verify [--seed N] [--versions N]"
}

fn command_snapshot(arguments: &[String]) -> Result<(), CliError> {
    if arguments.len() != 3 {
        return Err(CliError("snapshot requires STORE INPUT MANIFEST".into()));
    }
    let store = ObjectStore::new(&arguments[0])?;
    let manifest = snapshot_file(&store, &arguments[1], &arguments[2], DEFAULT_CONFIG)
        .map_err(|error| CliError(error.to_string()))?;
    println!(
        "snapshot saved: {} bytes, {} chunks",
        manifest.total_length,
        manifest.chunks.len()
    );
    Ok(())
}

fn command_restore(arguments: &[String]) -> Result<(), CliError> {
    if arguments.len() != 3 {
        return Err(CliError("restore requires STORE MANIFEST OUTPUT".into()));
    }
    let store = ObjectStore::new(&arguments[0])?;
    let manifest = read_manifest(&arguments[1]).map_err(|error| CliError(error.to_string()))?;
    restore_file(&store, &manifest, &arguments[2]).map_err(|error| CliError(error.to_string()))?;
    println!(
        "restored {} bytes from {} chunks",
        manifest.total_length,
        manifest.chunks.len()
    );
    Ok(())
}

#[derive(Serialize)]
struct Inspection<'a> {
    version: u32,
    total_length: u64,
    chunk_count: usize,
    chunks: Vec<InspectedChunk<'a>>,
}

#[derive(Serialize)]
struct InspectedChunk<'a> {
    digest: &'a str,
    length: u64,
    verified: bool,
}

fn command_inspect(arguments: &[String]) -> Result<(), CliError> {
    if arguments.len() != 2 {
        return Err(CliError("inspect requires STORE MANIFEST".into()));
    }
    let store = ObjectStore::new(&arguments[0])?;
    let manifest = read_manifest(&arguments[1]).map_err(|error| CliError(error.to_string()))?;
    let mut chunks = Vec::with_capacity(manifest.chunks.len());
    for chunk in &manifest.chunks {
        let verified = store.verify(&chunk.digest).map_err(|error| {
            CliError(format!(
                "object {} failed verification: {error}",
                chunk.digest
            ))
        })?;
        if verified != chunk.length {
            return Err(CliError(format!(
                "object {} has length {verified}, manifest expects {}",
                chunk.digest, chunk.length
            )));
        }
        chunks.push(InspectedChunk {
            digest: &chunk.digest,
            length: chunk.length,
            verified: true,
        });
    }
    let inspection = Inspection {
        version: manifest.version,
        total_length: manifest.total_length,
        chunk_count: manifest.chunks.len(),
        chunks,
    };
    println!("{}", serde_json::to_string_pretty(&inspection).unwrap());
    Ok(())
}

#[derive(Serialize)]
struct GcReport {
    dry_run: bool,
    manifest_count: usize,
    reachable_objects: usize,
    unreachable_objects: usize,
    reclaimable_bytes: u64,
    candidates: Vec<GcCandidate>,
}

#[derive(Serialize)]
struct GcCandidate {
    digest: String,
    bytes: u64,
}

fn command_gc(arguments: &[String]) -> Result<(), CliError> {
    if arguments.len() < 3 || arguments[0] != "--dry-run" {
        return Err(CliError("gc requires --dry-run STORE MANIFEST...".into()));
    }
    let store = ObjectStore::new(&arguments[1])?;
    let mut reachable = HashSet::new();
    for path in &arguments[2..] {
        let manifest = read_manifest(path).map_err(|error| CliError(error.to_string()))?;
        reachable.extend(manifest.chunks.into_iter().map(|chunk| chunk.digest));
    }
    let mut candidates = Vec::new();
    let mut reclaimable_bytes = 0u64;
    for digest in store.list_digests()? {
        if !reachable.contains(&digest) {
            let bytes = store.verify(&digest)?;
            reclaimable_bytes = reclaimable_bytes
                .checked_add(bytes)
                .ok_or_else(|| CliError("reclaimable byte count overflow".into()))?;
            candidates.push(GcCandidate { digest, bytes });
        }
    }
    candidates.sort_by(|left, right| left.digest.cmp(&right.digest));
    let report = GcReport {
        dry_run: true,
        manifest_count: arguments.len() - 2,
        reachable_objects: reachable.len(),
        unreachable_objects: candidates.len(),
        reclaimable_bytes,
        candidates,
    };
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    Ok(())
}

fn parse_options(arguments: &[String]) -> Result<(u64, usize), CliError> {
    let mut seed = 1808u64;
    let mut versions = 100usize;
    let mut index = 0;
    while index < arguments.len() {
        let value = arguments
            .get(index + 1)
            .ok_or_else(|| CliError(format!("missing value after {}", arguments[index])))?;
        match arguments[index].as_str() {
            "--seed" => {
                seed = value
                    .parse()
                    .map_err(|_| CliError("--seed must be an unsigned integer".into()))?;
            }
            "--versions" => {
                versions = value
                    .parse()
                    .map_err(|_| CliError("--versions must be a positive integer".into()))?;
                if versions == 0 || versions > 10_000 {
                    return Err(CliError("--versions must be between 1 and 10000".into()));
                }
            }
            option => return Err(CliError(format!("unknown option {option}"))),
        }
        index += 2;
    }
    Ok((seed, versions))
}

fn command_generate(arguments: &[String]) -> Result<(), CliError> {
    if arguments.is_empty() {
        return Err(CliError("generate requires OUTPUT_DIR".into()));
    }
    let (seed, versions) = parse_options(&arguments[1..])?;
    let output = Path::new(&arguments[0]);
    fs::create_dir_all(output)?;
    for (version, bytes) in synthetic_versions(seed, versions).iter().enumerate() {
        let path = output.join(format!("version-{version:05}.bin"));
        fs::write(path, bytes)?;
    }
    println!(
        "generated {versions} insertion-heavy versions in {}",
        output.display()
    );
    Ok(())
}

#[derive(Debug, Serialize)]
struct DedupStats {
    logical_bytes: u64,
    unique_bytes: u64,
    unique_chunks: usize,
    total_chunk_references: u64,
}

fn dedup_stats<'a>(chunks_by_version: impl Iterator<Item = &'a [Vec<u8>]>) -> DedupStats {
    let mut unique = HashMap::<String, u64>::new();
    let mut logical_bytes = 0u64;
    let mut total_chunk_references = 0u64;
    for chunks in chunks_by_version {
        for chunk in chunks {
            let digest = format!("{:x}", Sha256::digest(chunk));
            logical_bytes += chunk.len() as u64;
            total_chunk_references += 1;
            unique.entry(digest).or_insert(chunk.len() as u64);
        }
    }
    let unique_bytes = unique.values().sum();
    DedupStats {
        logical_bytes,
        unique_bytes,
        unique_chunks: unique.len(),
        total_chunk_references,
    }
}

fn split_versions(
    versions: &[Vec<u8>],
    config: ChunkConfig,
) -> Result<Vec<Vec<Vec<u8>>>, CliError> {
    let chunker = Chunker::new(config).map_err(CliError)?;
    versions
        .iter()
        .map(|version| {
            chunker
                .split_reader(Cursor::new(version), 64 * 1024)
                .map_err(|error| CliError(error.to_string()))
        })
        .collect()
}

fn command_verify(arguments: &[String]) -> Result<(), CliError> {
    let (seed, version_count) = parse_options(arguments)?;
    let versions = synthetic_versions(seed, version_count);
    let cdc_chunks = split_versions(&versions, DEFAULT_CONFIG)?;
    let fixed_chunks = versions
        .iter()
        .map(|version| {
            version
                .chunks(DEFAULT_CONFIG.target_size)
                .map(<[u8]>::to_vec)
                .collect()
        })
        .collect::<Vec<Vec<Vec<u8>>>>();
    let cdc_stats = dedup_stats(cdc_chunks.iter().map(Vec::as_slice));
    let fixed_stats = dedup_stats(fixed_chunks.iter().map(Vec::as_slice));
    if cdc_stats.unique_bytes >= fixed_stats.unique_bytes {
        return Err(CliError(format!(
            "content-defined deduplication ({}) did not improve on fixed-size chunks ({})",
            cdc_stats.unique_bytes, fixed_stats.unique_bytes
        )));
    }

    let latest = versions
        .last()
        .ok_or_else(|| CliError("no versions generated".into()))?;
    let chunker = Chunker::new(DEFAULT_CONFIG).map_err(CliError)?;
    let reference_chunks = chunker.split_bytes(latest);
    for read_size in [1, 7, 4096, 65_536] {
        let actual = chunker
            .split_reader(Cursor::new(latest), read_size)
            .map_err(|error| CliError(error.to_string()))?;
        if actual != reference_chunks {
            return Err(CliError(format!(
                "chunk boundaries differ with read buffer size {read_size}"
            )));
        }
    }

    let scratch = verify_scratch_dir()?;
    let outcome = verify_store_behavior(&scratch, latest, &reference_chunks);
    let cleanup = fs::remove_dir_all(&scratch);
    outcome?;
    cleanup?;

    let report = serde_json::json!({
        "ok": true,
        "seed": seed,
        "versions": version_count,
        "restored_bytes": latest.len(),
        "read_buffer_sizes_checked": [1, 7, 4096, 65536],
        "corrupted_object_rejected": true,
        "interrupted_write_recovery": true,
        "content_defined": cdc_stats,
        "fixed_size": fixed_stats,
        "deduplication_improvement_bytes": fixed_stats.unique_bytes - cdc_stats.unique_bytes,
    });
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    Ok(())
}

fn verify_store_behavior(
    scratch: &Path,
    latest: &[u8],
    chunks: &[Vec<u8>],
) -> Result<(), CliError> {
    let store_path = scratch.join("store");
    let store = ObjectStore::new(&store_path)?;
    let mut references = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        references.push(ChunkRef {
            digest: store.put(chunk)?,
            length: chunk.len() as u64,
        });
    }
    let manifest = Manifest::new(latest.len() as u64, references).map_err(CliError)?;
    let manifest_path = scratch.join("latest.manifest.json");
    let encoded = manifest.encode().map_err(CliError)?;
    fs::write(&manifest_path, encoded)?;
    let decoded = read_manifest(&manifest_path).map_err(|error| CliError(error.to_string()))?;
    let output_path = scratch.join("restored.bin");
    restore_file(&store, &decoded, &output_path).map_err(|error| CliError(error.to_string()))?;
    let restored = fs::read(&output_path)?;
    if restored != latest
        || restore_to_bytes(&store, &decoded).map_err(|e| CliError(e.to_string()))? != latest
    {
        return Err(CliError("byte-exact restore check failed".into()));
    }

    let corrupt_store = ObjectStore::new(scratch.join("corrupt-store"))?;
    let corrupt_digest = corrupt_store.put(b"object to corrupt")?;
    let object_path = object_path(corrupt_store.root(), &corrupt_digest);
    let mut object = fs::OpenOptions::new().write(true).open(object_path)?;
    object.write_all(b"corrupt object!")?;
    object.sync_all()?;
    if corrupt_store.get(&corrupt_digest).is_ok() {
        return Err(CliError("corrupted object was accepted".into()));
    }

    let orphan = store_path.join("tmp").join("chunk-interrupted.partial");
    fs::create_dir_all(orphan.parent().unwrap())?;
    let interrupted_bytes = b"incomplete object";
    fs::write(&orphan, interrupted_bytes)?;
    drop(store);
    let recovered_store = ObjectStore::new(&store_path)?;
    let recovery_digest = recovered_store.put(b"recovery after interrupted write")?;
    if recovered_store.get(&recovery_digest)? != b"recovery after interrupted write" {
        return Err(CliError(
            "object store did not recover after interrupted write".into(),
        ));
    }
    let listed = recovered_store.list_digests()?;
    let interrupted_digest = format!("{:x}", Sha256::digest(interrupted_bytes));
    if !listed.contains(&recovery_digest) || listed.contains(&interrupted_digest) {
        return Err(CliError(
            "interrupted staging data was published as an object".into(),
        ));
    }
    Ok(())
}

fn object_path(root: &Path, digest: &str) -> PathBuf {
    root.join("objects")
        .join("sha256")
        .join(&digest[..2])
        .join(digest)
}

fn verify_scratch_dir() -> Result<PathBuf, CliError> {
    static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for _ in 0..32 {
        let suffix = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = root.join(format!(".verify-{}-{suffix}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(CliError(
        "could not create verification scratch directory".into(),
    ))
}

fn synthetic_versions(seed: u64, versions: usize) -> Vec<Vec<u8>> {
    let mut random = DeterministicRng::new(seed);
    let mut current = (0..256 * 1024)
        .map(|_| random.next_u8())
        .collect::<Vec<_>>();
    let mut result = Vec::with_capacity(versions);
    for version in 0..versions {
        result.push(current.clone());
        if version + 1 == versions {
            break;
        }
        let insertion_length = 97 + (version % 97);
        let insertion = (0..insertion_length)
            .map(|_| random.next_u8())
            .collect::<Vec<_>>();
        let max_position = current.len();
        let insertion_position = (random.next_u64() as usize) % (max_position + 1);
        current.splice(insertion_position..insertion_position, insertion);
    }
    result
}

struct DeterministicRng(u64);

impl DeterministicRng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    fn next_u8(&mut self) -> u8 {
        (self.next_u64() >> 24) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generator_is_seeded_and_insertion_heavy() {
        let first = synthetic_versions(1808, 5);
        assert_eq!(first, synthetic_versions(1808, 5));
        assert!(first.windows(2).all(|pair| pair[1].len() > pair[0].len()));
    }

    #[test]
    fn dedup_measure_uses_unique_content_objects() {
        let duplicate = vec![b"same".to_vec()];
        let stats = dedup_stats([duplicate.as_slice(), duplicate.as_slice()].into_iter());
        assert_eq!(stats.logical_bytes, 8);
        assert_eq!(stats.unique_bytes, 4);
        assert_eq!(stats.unique_chunks, 1);
    }
}
