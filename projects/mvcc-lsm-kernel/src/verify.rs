//! Deterministic end-to-end verification used by the project-local CLI.

use crate::wal::{Batch, Operation, Wal};
use crate::{CrashPoint, Mutation, Stats, Store};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const CRASH_POINTS: [CrashPoint; 4] = [
    CrashPoint::AfterRunFileSync,
    CrashPoint::AfterRunRename,
    CrashPoint::AfterManifestFileSync,
    CrashPoint::AfterManifestRename,
];

/// Run seeded crash-recovery, snapshot/compaction, and corruption checks.
pub fn run(seed: u64, crash_cases: usize) -> Result<(), Box<dyn Error>> {
    let work = VerifyWorkspace::create(seed)?;
    let mut amplification = Amplification::default();
    verify_crash_recovery(&work.path, seed, crash_cases, &mut amplification)?;
    verify_snapshot_compaction(&work.path, &mut amplification)?;
    verify_interior_wal_corruption(&work.path)?;
    println!(
        "verified seed={seed} crash_cases={crash_cases}; logical_write_bytes={} physical_write_bytes={} write_amplification={:.2}x; point_run_reads={} scan_run_reads={} records_examined={}",
        amplification.logical_write_bytes,
        amplification.physical_write_bytes(),
        amplification.write_amplification(),
        amplification.point_run_reads,
        amplification.scan_run_reads,
        amplification.records_examined,
    );
    Ok(())
}

fn verify_crash_recovery(
    root: &Path,
    seed: u64,
    crash_cases: usize,
    amplification: &mut Amplification,
) -> Result<(), Box<dyn Error>> {
    for case in 0..crash_cases {
        let path = root.join(format!("crash-{case:03}"));
        fs::create_dir(&path)?;
        let mut rng =
            DeterministicRng::new(seed ^ (case as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut oracle = BTreeMap::<Vec<u8>, Vec<u8>>::new();
        let point = CRASH_POINTS[case % CRASH_POINTS.len()];
        {
            let mut store = Store::open(&path)?;
            // Every case has multiple acknowledged WAL frames before the
            // publication fault, so recovery must replay a real history.
            for batch_index in 0..8 {
                let operations = make_batch(&mut rng, case, batch_index);
                store.write_batch(operations.clone())?;
                amplification.logical_write_bytes = amplification
                    .logical_write_bytes
                    .saturating_add(logical_bytes(&operations));
                apply_oracle(&mut oracle, operations);
            }

            match store.flush_with_crash(Some(point)) {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => {
                    return Err(format!("publication failed before {point:?}: {error}").into())
                }
                Ok(()) => {
                    return Err(
                        format!("crash injection {point:?} did not interrupt publication").into(),
                    )
                }
            }
            amplification.add_stats(store.stats());
        }

        let mut reopened = Store::open(&path)?;
        let snapshot = reopened.snapshot();
        let actual = reopened.scan(&snapshot, None, None)?;
        amplification.add_stats(reopened.stats());
        let expected = oracle.into_iter().collect::<Vec<_>>();
        if actual != expected {
            return Err(format!(
                "recovery mismatch after {point:?} in case {case}: expected {} rows, got {}",
                expected.len(),
                actual.len()
            )
            .into());
        }
    }
    Ok(())
}

fn verify_snapshot_compaction(
    root: &Path,
    amplification: &mut Amplification,
) -> Result<(), Box<dyn Error>> {
    let path = root.join("snapshot-compaction");
    fs::create_dir(&path)?;
    let mut store = Store::open(&path)?;
    let first_batch = vec![
        put(b"alpha", b"old-alpha"),
        put(b"bravo", b"old-bravo"),
        put(b"charlie", b"old-charlie"),
    ];
    store.write_batch(first_batch.clone())?;
    amplification.logical_write_bytes = amplification
        .logical_write_bytes
        .saturating_add(logical_bytes(&first_batch));
    store.flush_with_crash(None)?;
    let old_snapshot = store.snapshot();
    let expected_old = vec![
        (b"alpha".to_vec(), b"old-alpha".to_vec()),
        (b"bravo".to_vec(), b"old-bravo".to_vec()),
        (b"charlie".to_vec(), b"old-charlie".to_vec()),
    ];

    let second_batch = vec![
        put(b"alpha", b"new-alpha"),
        Mutation::Delete {
            key: b"bravo".to_vec(),
        },
        put(b"delta", b"new-delta"),
    ];
    store.write_batch(second_batch.clone())?;
    amplification.logical_write_bytes = amplification
        .logical_write_bytes
        .saturating_add(logical_bytes(&second_batch));
    store.flush_with_crash(None)?;
    if !store.compact_two_runs()? {
        return Err("two-run compaction did not find the two published runs".into());
    }

    let old_rows = store.scan(&old_snapshot, None, None)?;
    if old_rows != expected_old {
        return Err(format!(
            "snapshot changed across compaction: expected {expected_old:?}, got {old_rows:?}"
        )
        .into());
    }
    if store.get_snapshot(&old_snapshot, b"alpha")? != Some(b"old-alpha".to_vec()) {
        return Err("point lookup changed the oldest snapshot across compaction".into());
    }
    let current_snapshot = store.snapshot();
    let current_rows = store.scan(&current_snapshot, None, None)?;
    let expected_current = vec![
        (b"alpha".to_vec(), b"new-alpha".to_vec()),
        (b"charlie".to_vec(), b"old-charlie".to_vec()),
        (b"delta".to_vec(), b"new-delta".to_vec()),
    ];
    if current_rows != expected_current {
        return Err(format!(
            "current view changed across compaction: expected {expected_current:?}, got {current_rows:?}"
        )
        .into());
    }
    if store.get_snapshot(&current_snapshot, b"bravo")?.is_some()
        || store.get_snapshot(&current_snapshot, b"alpha")? != Some(b"new-alpha".to_vec())
    {
        return Err("current point lookups changed across compaction".into());
    }
    amplification.add_stats(store.stats());
    Ok(())
}

fn verify_interior_wal_corruption(root: &Path) -> Result<(), Box<dyn Error>> {
    let path = root.join("interior-corruption");
    fs::create_dir(&path)?;
    let wal_path = path.join("wal.log");
    {
        let (mut wal, recovered) = Wal::open(&wal_path)?;
        if !recovered.is_empty() {
            return Err("new corruption-test WAL was not empty".into());
        }
        wal.append(&Batch {
            sequence: 1,
            operations: vec![Operation::Put(b"first".to_vec(), b"value-1".to_vec())],
        })?;
        wal.append(&Batch {
            sequence: 2,
            operations: vec![Operation::Put(b"second".to_vec(), b"value-2".to_vec())],
        })?;
    }

    let mut file = OpenOptions::new().read(true).write(true).open(&wal_path)?;
    let file_len = file.metadata()?.len();
    if file_len < 24 {
        return Err("corruption-test WAL did not contain two complete frames".into());
    }
    let mut header = [0_u8; 12];
    file.read_exact(&mut header)?;
    let first_payload_len = u32::from_le_bytes(header[4..8].try_into()?) as u64;
    let first_frame_len = 12 + first_payload_len + 4;
    if first_frame_len >= file_len {
        return Err("corruption-test WAL did not contain a later frame".into());
    }
    // Flip a byte in the first complete payload while leaving the second
    // frame intact. Recovery must reject interior corruption, not treat it
    // as a discardable torn tail.
    file.seek(SeekFrom::Start(12))?;
    let mut byte = [0_u8; 1];
    file.read_exact(&mut byte)?;
    byte[0] ^= 0x40;
    file.seek(SeekFrom::Start(12))?;
    file.write_all(&byte)?;
    file.sync_all()?;
    drop(file);

    match Wal::open(&wal_path) {
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => Ok(()),
        Err(error) => {
            Err(format!("interior WAL corruption returned the wrong error: {error}").into())
        }
        Ok(_) => Err("interior WAL corruption was silently accepted".into()),
    }
}

fn make_batch(rng: &mut DeterministicRng, case: usize, batch_index: usize) -> Vec<Mutation> {
    let count = 1 + (rng.next() % 5) as usize;
    let mut used = BTreeSet::new();
    let mut operations = Vec::with_capacity(count);
    for item in 0..count {
        let key_number = loop {
            let candidate = (rng.next() % 64) as u8;
            if used.insert(candidate) {
                break candidate;
            }
        };
        let key = format!("key-{key_number:02}").into_bytes();
        if rng.next().is_multiple_of(5) {
            operations.push(Mutation::Delete { key });
        } else {
            let value = format!(
                "case-{case}-batch-{batch_index}-item-{item}-value-{}",
                rng.next()
            )
            .into_bytes();
            operations.push(Mutation::Put { key, value });
        }
    }
    operations
}

fn apply_oracle(oracle: &mut BTreeMap<Vec<u8>, Vec<u8>>, operations: Vec<Mutation>) {
    for operation in operations {
        match operation {
            Mutation::Put { key, value } => {
                oracle.insert(key, value);
            }
            Mutation::Delete { key } => {
                oracle.remove(&key);
            }
        }
    }
}

fn put(key: &[u8], value: &[u8]) -> Mutation {
    Mutation::Put {
        key: key.to_vec(),
        value: value.to_vec(),
    }
}

fn logical_bytes(operations: &[Mutation]) -> u64 {
    operations.iter().fold(0_u64, |total, operation| {
        total.saturating_add(match operation {
            Mutation::Put { key, value } => (key.len() + value.len()) as u64,
            Mutation::Delete { key } => key.len() as u64,
        })
    })
}

#[derive(Default)]
struct Amplification {
    logical_write_bytes: u64,
    wal_bytes_written: u64,
    run_bytes_written: u64,
    manifest_bytes_written: u64,
    point_run_reads: u64,
    scan_run_reads: u64,
    records_examined: u64,
}

impl Amplification {
    fn add_stats(&mut self, stats: &Stats) {
        self.wal_bytes_written = self
            .wal_bytes_written
            .saturating_add(stats.wal_bytes_written);
        self.run_bytes_written = self
            .run_bytes_written
            .saturating_add(stats.run_bytes_written);
        self.manifest_bytes_written = self
            .manifest_bytes_written
            .saturating_add(stats.manifest_bytes_written);
        self.point_run_reads = self.point_run_reads.saturating_add(stats.point_run_reads);
        self.scan_run_reads = self.scan_run_reads.saturating_add(stats.scan_run_reads);
        self.records_examined = self.records_examined.saturating_add(stats.records_examined);
    }

    fn physical_write_bytes(&self) -> u64 {
        self.wal_bytes_written
            .saturating_add(self.run_bytes_written)
            .saturating_add(self.manifest_bytes_written)
    }

    fn write_amplification(&self) -> f64 {
        if self.logical_write_bytes == 0 {
            0.0
        } else {
            self.physical_write_bytes() as f64 / self.logical_write_bytes as f64
        }
    }
}

struct DeterministicRng(u64);

impl DeterministicRng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0xa076_1d64_78bd_642f
        } else {
            seed
        })
    }

    fn next(&mut self) -> u64 {
        // xorshift64* is small, reproducible, and sufficient for scenario
        // generation; this is not used for cryptographic randomness.
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}

struct VerifyWorkspace {
    path: PathBuf,
}

impl VerifyWorkspace {
    fn create(seed: u64) -> Result<Self, Box<dyn Error>> {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        for attempt in 0..100_u32 {
            let path = base.join(format!(
                ".verify-{}-{seed}-{nonce}-{attempt}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Err("unable to allocate a workspace-local verification directory".into())
    }
}

impl Drop for VerifyWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
