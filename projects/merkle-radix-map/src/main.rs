use clap::{Parser, Subcommand};
use merkle_radix_map::{storage::Repository, verify_proof, Hash, Map, ProofClaim, MAX_PROOF_BYTES};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::error::Error;
use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "merkle-radix-map",
    about = "Immutable authenticated byte-key map"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Build a snapshot from a JSON array of UTF-8 key/value pairs.
    Build {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        snapshot: String,
        #[arg(long)]
        input: PathBuf,
    },
    /// Apply sets and deletes to one snapshot and save a new root.
    Update {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        snapshot: String,
        #[arg(long)]
        new_snapshot: String,
        #[arg(long = "set", value_name = "KEY=VALUE")]
        sets: Vec<String>,
        #[arg(long = "delete", value_name = "KEY")]
        deletes: Vec<String>,
    },
    /// Generate a membership or non-membership proof as lowercase hex.
    Prove {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        snapshot: String,
        #[arg(long)]
        key: String,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Verify proof bytes against a trusted root and an explicit claim.
    VerifyProof {
        #[arg(long)]
        root: String,
        #[arg(long)]
        key: String,
        #[arg(long, conflicts_with = "proof_file")]
        proof: Option<String>,
        #[arg(long, conflicts_with = "proof")]
        proof_file: Option<PathBuf>,
        #[arg(long, conflicts_with = "absent")]
        value: Option<String>,
        #[arg(long, conflicts_with = "value")]
        absent: bool,
    },
    /// Print root identity, entry count, and reachable node count.
    Inspect {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        snapshot: String,
    },
    /// Export a root and only the node blobs reachable from that root.
    Export {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        snapshot: String,
        #[arg(long)]
        output: PathBuf,
    },
    /// Check reference-map equivalence, canonical roots, snapshots, and proofs.
    Verify {
        #[arg(long, default_value_t = 20320)]
        seed: u64,
        #[arg(long, default_value_t = 20000)]
        operations: usize,
    },
    /// Build a map, verify sampled proofs, and report storage/proof statistics.
    Bench {
        #[arg(long, default_value_t = 100000)]
        keys: usize,
        #[arg(long, default_value_t = 10000)]
        proofs: usize,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Deserialize)]
struct InputEntry {
    key: String,
    value: String,
}

fn main() -> Result<(), Box<dyn Error>> {
    match Cli::parse().command {
        Command::Build {
            store,
            snapshot,
            input,
        } => {
            let entries: Vec<InputEntry> = serde_json::from_slice(&fs::read(input)?)?;
            let map = Map::from_entries(
                entries
                    .into_iter()
                    .map(|entry| (entry.key.into_bytes(), entry.value.into_bytes())),
            )?;
            let repo = Repository::open(store)?;
            repo.save_snapshot(&snapshot, &map)?;
            println!("{}", hex::encode(map.root_hash()));
        }
        Command::Update {
            store,
            snapshot,
            new_snapshot,
            sets,
            deletes,
        } => {
            let repo = Repository::open(store)?;
            let mut map = repo.load_snapshot(&snapshot)?;
            for set in sets {
                let (key, value) = set.split_once('=').ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--set must use KEY=VALUE syntax",
                    )
                })?;
                map = map.insert(key.as_bytes(), value.as_bytes())?;
            }
            for key in deletes {
                map = map.remove(key.as_bytes())?;
            }
            repo.save_snapshot(&new_snapshot, &map)?;
            println!("{}", hex::encode(map.root_hash()));
        }
        Command::Prove {
            store,
            snapshot,
            key,
            output,
        } => {
            let map = Repository::open(store)?.load_snapshot(&snapshot)?;
            let encoded = hex::encode(map.prove(key.as_bytes())?);
            match output {
                Some(path) => {
                    let mut file = fs::File::create(path)?;
                    writeln!(file, "{encoded}")?;
                }
                None => println!("{encoded}"),
            }
        }
        Command::VerifyProof {
            root,
            key,
            proof,
            proof_file,
            value,
            absent,
        } => {
            let root = parse_root(&root)?;
            let proof_bytes = match (proof, proof_file) {
                (Some(encoded), None) => {
                    if encoded.len() > MAX_PROOF_BYTES.saturating_mul(2) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "proof hex exceeds configured size bound",
                        )
                        .into());
                    }
                    hex::decode(encoded)?
                }
                (None, Some(path)) => read_proof_file(&path)?,
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "provide exactly one of --proof or --proof-file",
                    )
                    .into())
                }
            };
            let claim = match (value.as_deref(), absent) {
                (Some(value), false) => ProofClaim::Membership(value.as_bytes()),
                (None, true) => ProofClaim::NonMembership,
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "provide exactly one of --value or --absent",
                    )
                    .into())
                }
            };
            verify_proof(&root, key.as_bytes(), &proof_bytes, claim)?;
            println!("valid");
        }
        Command::Inspect { store, snapshot } => {
            let map = Repository::open(store)?.load_snapshot(&snapshot)?;
            let output = serde_json::json!({
                "snapshot": snapshot,
                "root": hex::encode(map.root_hash()),
                "entries": map.len(),
                "nodes": map.node_count(),
            });
            println!("{}", serde_json::to_string_pretty(&output)?);
        }
        Command::Export {
            store,
            snapshot,
            output,
        } => {
            let repo = Repository::open(store)?;
            let count = repo.export_snapshot(&snapshot, output)?;
            println!("exported {count} reachable nodes");
        }
        Command::Verify { seed, operations } => run_verify(seed, operations)?,
        Command::Bench { keys, proofs, json } => run_bench(keys, proofs, json)?,
    }
    Ok(())
}

fn run_verify(seed: u64, operations: usize) -> Result<(), Box<dyn Error>> {
    let mut rng = DeterministicRng::new(seed);
    let mut map = Map::new();
    let mut reference = BTreeMap::<Vec<u8>, Vec<u8>>::new();
    let mut history = Vec::new();
    let checkpoint_interval = (operations / 8).max(1);

    for operation in 0..operations {
        let slot = (rng.next() % 512) as usize;
        let key = format!("key-{slot:04}").into_bytes();
        if rng.next() % 100 < 68 {
            let value = format!("value-{:016x}", rng.next()).into_bytes();
            map = map.insert(&key, &value)?;
            reference.insert(key, value);
        } else if reference.remove(&key).is_some() {
            map = map.remove(&key)?;
        }

        ensure(
            map.entries() == sorted_entries(&reference),
            "map differs from BTreeMap reference",
        )?;
        if (operation + 1) % checkpoint_interval == 0 {
            history.push((map.clone(), reference.clone(), map.root_hash()));
        }
    }
    history.push((map.clone(), reference.clone(), map.root_hash()));
    let checkpoint_count = history.len();

    let entries = map.entries();
    let forward = Map::from_entries(entries.iter().cloned())?;
    let reverse = Map::from_entries(entries.iter().rev().cloned())?;
    ensure(
        forward.root_hash() == reverse.root_hash() && forward.root_hash() == map.root_hash(),
        "root depends on insertion order",
    )?;

    for (snapshot, expected, root) in history {
        ensure(
            snapshot.root_hash() == root,
            "historical root changed after later updates",
        )?;
        ensure(
            snapshot.entries() == sorted_entries(&expected),
            "historical snapshot contents changed after later updates",
        )?;
    }

    check_proof_rejections(&map)?;
    println!(
        "verified {operations} operations, {} entries, {} immutable checkpoints, root {}",
        map.entries().len(),
        checkpoint_count,
        hex::encode(map.root_hash())
    );
    Ok(())
}

fn run_bench(keys: usize, proof_count: usize, json: bool) -> Result<(), Box<dyn Error>> {
    if keys < 2 || proof_count == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "bench requires at least two keys and one proof",
        )
        .into());
    }

    let started = Instant::now();
    let mut before = Map::new();
    for index in 0..keys {
        let key = format!("key-{index:08}");
        let value = format!("value-{index:08}");
        before = before.insert(key.as_bytes(), value.as_bytes())?;
    }
    let before_node_count = before.node_count();
    let before_hashes = before.node_hashes();

    let mut sizes = Vec::with_capacity(proof_count);
    for proof_index in 0..proof_count {
        let key_index = proof_index % keys;
        let key = format!("key-{key_index:08}");
        let value = format!("value-{key_index:08}");
        let proof = before.prove(key.as_bytes())?;
        verify_proof(
            &before.root_hash(),
            key.as_bytes(),
            &proof,
            ProofClaim::Membership(value.as_bytes()),
        )?;
        sizes.push(proof.len());
    }

    let after = before.insert(b"key-00000000", b"updated-value")?;
    let after_node_count = after.node_count();
    let after_hashes = after.node_hashes();
    let before_hashes: HashSet<Hash> = before_hashes.into_iter().collect();
    let reused_nodes = after_hashes
        .iter()
        .filter(|hash| before_hashes.contains(*hash))
        .count();

    check_proof_rejections(&before)?;
    sizes.sort_unstable();
    let p50 = percentile(&sizes, 50);
    let p95 = percentile(&sizes, 95);
    let max = sizes.last().copied().unwrap_or_default();
    let elapsed_ms = started.elapsed().as_millis();

    if json {
        let report = serde_json::json!({
            "keys": keys,
            "proofs": proof_count,
            "nodes_before": before_node_count,
            "nodes_after_update": after_node_count,
            "reused_nodes": reused_nodes,
            "proof_bytes_p50": p50,
            "proof_bytes_p95": p95,
            "proof_bytes_max": max,
            "elapsed_ms": elapsed_ms,
            "rejection_checks": {
                "mutated_hash": true,
                "truncated_proof": true,
                "incorrect_absence_claim": true,
                "oversized_proof": true
            }
        });
        println!("{}", serde_json::to_string(&report)?);
    } else {
        println!(
            "keys={keys} proofs={proof_count} nodes_before={} nodes_after_update={} reused_nodes={reused_nodes} proof_bytes_p50={p50} proof_bytes_p95={p95} proof_bytes_max={max} elapsed_ms={elapsed_ms}",
            before_node_count,
            after_node_count
        );
        println!("all proof rejection checks passed");
    }
    Ok(())
}

fn check_proof_rejections(map: &Map) -> Result<(), Box<dyn Error>> {
    let proof_map = map
        .insert(b"__proof_probe_a__", b"a")?
        .insert(b"__proof_probe_b__", b"b")?;
    let entries = proof_map.entries();
    let Some((key, value)) = entries.first() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "proof checks need a non-empty map",
        )
        .into());
    };
    let root = proof_map.root_hash();
    let proof = proof_map.prove(key)?;
    let mutated = mutate_first_child_hash(&proof).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "proof does not contain a child hash to mutate",
        )
    })?;

    ensure(
        verify_proof(&root, key, &mutated, ProofClaim::Membership(value)).is_err(),
        "mutated child hash was accepted",
    )?;
    ensure(
        verify_proof(
            &root,
            key,
            &proof[..proof.len().saturating_sub(1)],
            ProofClaim::Membership(value),
        )
        .is_err(),
        "truncated proof was accepted",
    )?;
    ensure(
        verify_proof(&root, key, &proof, ProofClaim::NonMembership).is_err(),
        "membership proof accepted an incorrect absence claim",
    )?;
    ensure(
        verify_proof(
            &root,
            key,
            &vec![0; MAX_PROOF_BYTES + 1],
            ProofClaim::Membership(value),
        )
        .is_err(),
        "over-budget proof was accepted",
    )?;
    Ok(())
}

fn mutate_first_child_hash(proof: &[u8]) -> Option<Vec<u8>> {
    if proof.len() < 10 || &proof[..4] != b"MRP1" {
        return None;
    }
    let frame_len = u32::from_be_bytes(proof.get(6..10)?.try_into().ok()?) as usize;
    let frame_start = 10usize;
    let frame_end = frame_start.checked_add(frame_len)?;
    let node = proof.get(frame_start..frame_end)?;
    if node.get(..4)? != b"MRN1" {
        return None;
    }

    let prefix_len = usize::from(u16::from_be_bytes(node.get(4..6)?.try_into().ok()?));
    let mut cursor = 6usize.checked_add(prefix_len)?;
    let value_tag = *node.get(cursor)?;
    cursor += 1;
    match value_tag {
        0 => {}
        1 => {
            let value_len =
                u32::from_be_bytes(node.get(cursor..cursor + 4)?.try_into().ok()?) as usize;
            cursor = cursor.checked_add(4)?.checked_add(value_len)?;
        }
        _ => return None,
    }
    let child_count = u16::from_be_bytes(node.get(cursor..cursor + 2)?.try_into().ok()?);
    if child_count == 0 {
        return None;
    }
    cursor += 2;
    let hash_offset = frame_start.checked_add(cursor)?.checked_add(1)?;
    let mut mutated = proof.to_vec();
    *mutated.get_mut(hash_offset)? ^= 1;
    Some(mutated)
}

fn read_proof_file(path: &PathBuf) -> io::Result<Vec<u8>> {
    let max_file_bytes = MAX_PROOF_BYTES.saturating_mul(2).saturating_add(1024);
    let mut file = fs::File::open(path)?.take(max_file_bytes as u64 + 1);
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    if bytes.len() > max_file_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "proof file exceeds configured input bound",
        ));
    }
    let first = bytes
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace());
    if first.is_some_and(|byte| byte.is_ascii_hexdigit()) {
        let text = String::from_utf8(bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "proof hex is not UTF-8"))?;
        let decoded = hex::decode(text.trim()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "proof file is not valid hex")
        })?;
        if decoded.len() > MAX_PROOF_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "proof file exceeds configured size bound",
            ));
        }
        Ok(decoded)
    } else {
        if bytes.len() > MAX_PROOF_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "proof file exceeds configured size bound",
            ));
        }
        Ok(bytes)
    }
}

fn parse_root(encoded: &str) -> io::Result<Hash> {
    if encoded.len() != 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "root must contain exactly 64 hexadecimal characters",
        ));
    }
    let decoded = hex::decode(encoded)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "root must be hexadecimal"))?;
    decoded
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "root must encode 32 bytes"))
}

fn sorted_entries(reference: &BTreeMap<Vec<u8>, Vec<u8>>) -> Vec<(Vec<u8>, Vec<u8>)> {
    reference
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn ensure(condition: bool, message: &str) -> io::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidData, message))
    }
}

fn percentile(sorted: &[usize], percent: usize) -> usize {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (sorted.len() * percent).div_ceil(100).saturating_sub(1);
    sorted[rank.min(sorted.len() - 1)]
}

struct DeterministicRng(u64);

impl DeterministicRng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x9e37_79b9_7f4a_7c15)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }
}
