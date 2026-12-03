use segmented_wal_rs::{inspect, read_all, recover, Durability, Wal, WalConfig, WalError};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

fn config(segment_size: u64, max_record_size: u32) -> WalConfig {
    WalConfig {
        segment_size,
        max_record_size,
        durability: Durability::SyncEach,
    }
}

fn segments(path: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "wal"))
        .collect();
    paths.sort();
    paths
}

#[test]
fn rotates_at_the_segment_limit_and_preserves_global_order() {
    let dir = tempfile::tempdir().unwrap();
    // A segment holds exactly three four-byte records after its 32-byte header.
    let wal = Wal::open(dir.path(), config(104, 4)).unwrap();
    for sequence in 1..=8 {
        let payload = format!("{sequence:04}");
        assert_eq!(wal.append(payload.as_bytes()).unwrap(), sequence);
    }
    drop(wal);

    let paths = segments(dir.path());
    assert_eq!(paths.len(), 3);
    assert!(paths
        .iter()
        .all(|path| fs::metadata(path).unwrap().len() <= 104));
    let records = read_all(dir.path(), 4).unwrap();
    assert_eq!(
        records
            .iter()
            .map(|record| record.sequence)
            .collect::<Vec<_>>(),
        (1..=8).collect::<Vec<_>>()
    );
    assert!(records
        .windows(2)
        .all(|pair| pair[0].segment_id <= pair[1].segment_id));
    assert_eq!(records[0].payload, b"0001");
    assert_eq!(records[7].payload, b"0008");
}

#[test]
fn recovery_truncates_only_an_incomplete_final_tail() {
    let dir = tempfile::tempdir().unwrap();
    let wal = Wal::open(dir.path(), config(4096, 64)).unwrap();
    for payload in [
        b"first".as_slice(),
        b"second".as_slice(),
        b"third".as_slice(),
    ] {
        wal.append(payload).unwrap();
    }
    drop(wal);

    let path = segments(dir.path()).pop().unwrap();
    let valid_len = fs::metadata(&path).unwrap().len();
    let torn = b"WREC\x05\x00";
    OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(torn)
        .unwrap();
    let torn_len = fs::metadata(&path).unwrap().len();

    let inspected = inspect(dir.path(), 64).unwrap();
    assert_eq!(inspected.truncated_bytes, torn.len() as u64);
    assert_eq!(
        fs::metadata(&path).unwrap().len(),
        torn_len,
        "inspect is read-only"
    );

    let summary = recover(dir.path(), 64).unwrap();
    assert_eq!(summary.truncated_bytes, torn.len() as u64);
    assert_eq!(fs::metadata(&path).unwrap().len(), valid_len);
    let records = read_all(dir.path(), 64).unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(records[2].payload, b"third");
}

#[test]
fn complete_committed_record_checksum_mismatch_is_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let wal = Wal::open(dir.path(), config(4096, 64)).unwrap();
    wal.append(b"first").unwrap();
    wal.append(b"second").unwrap();
    drop(wal);

    let path = segments(dir.path()).pop().unwrap();
    let original_len = fs::metadata(&path).unwrap().len();
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    // The first payload begins after the 32-byte segment and 20-byte record headers.
    file.seek(SeekFrom::Start(52)).unwrap();
    let mut byte = [0_u8; 1];
    file.read_exact(&mut byte).unwrap();
    file.seek(SeekFrom::Start(52)).unwrap();
    file.write_all(&[byte[0] ^ 0x80]).unwrap();
    file.sync_all().unwrap();

    let error = recover(dir.path(), 64).unwrap_err();
    assert!(matches!(error, WalError::Corruption { .. }));
    assert!(error.to_string().contains("checksum mismatch"));
    assert_eq!(fs::metadata(&path).unwrap().len(), original_len);
}

#[test]
fn sequence_gap_is_reported_as_corruption_before_checksum_validation() {
    let dir = tempfile::tempdir().unwrap();
    let wal = Wal::open(dir.path(), config(4096, 64)).unwrap();
    wal.append(b"one").unwrap();
    wal.append(b"two").unwrap();
    drop(wal);

    let path = segments(dir.path()).pop().unwrap();
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    // First record is 20 header bytes plus 3 payload bytes. Patch the next sequence field.
    file.seek(SeekFrom::Start(32 + 23 + 8)).unwrap();
    file.write_all(&99_u64.to_le_bytes()).unwrap();
    file.sync_all().unwrap();

    let error = recover(dir.path(), 64).unwrap_err();
    assert!(matches!(error, WalError::Corruption { .. }));
    assert!(error.to_string().contains("sequence 99, expected 2"));
}

#[test]
fn concurrent_group_commit_appends_return_in_global_sequence_order() {
    let dir = tempfile::tempdir().unwrap();
    let wal = Arc::new(
        Wal::open(
            dir.path(),
            WalConfig {
                segment_size: 4096,
                max_record_size: 64,
                durability: Durability::GroupCommit {
                    max_batch: 4,
                    max_delay: Duration::from_millis(20),
                },
            },
        )
        .unwrap(),
    );
    let writers: Vec<_> = (0..12)
        .map(|index| {
            let wal = Arc::clone(&wal);
            std::thread::spawn(move || {
                let payload = format!("writer-{index}");
                (wal.append(payload.as_bytes()).unwrap(), payload)
            })
        })
        .collect();
    let mut acknowledged: Vec<_> = writers
        .into_iter()
        .map(|writer| writer.join().unwrap())
        .collect();
    acknowledged.sort_by_key(|(sequence, _)| *sequence);
    assert_eq!(
        acknowledged
            .iter()
            .map(|(sequence, _)| *sequence)
            .collect::<Vec<_>>(),
        (1..=12).collect::<Vec<_>>()
    );
    drop(wal);

    let records = read_all(dir.path(), 64).unwrap();
    assert_eq!(records.len(), 12);
    for (record, (sequence, payload)) in records.iter().zip(acknowledged) {
        assert_eq!(record.sequence, sequence);
        assert_eq!(record.payload, payload.as_bytes());
    }
}
