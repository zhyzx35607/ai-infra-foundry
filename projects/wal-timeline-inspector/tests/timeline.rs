use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use wal_timeline_inspector::{inspect_segments, Limits, SegmentSpec};

fn crc32(bytes: &[u8]) -> u32 {
    let mut c = !0u32;
    for b in bytes {
        c ^= u32::from(*b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(c & 1));
        }
    }
    !c
}
fn segment(ordinal: u64, seqs: &[u64], torn: bool) -> Vec<u8> {
    let mut b = b"WAL1".to_vec();
    b.extend_from_slice(&ordinal.to_le_bytes());
    let c = crc32(&b);
    b.extend_from_slice(&c.to_le_bytes());
    for seq in seqs {
        let mut h = seq.to_le_bytes().to_vec();
        h.extend_from_slice(&1u32.to_le_bytes());
        let mut checked = h.clone();
        checked.push(*seq as u8);
        let c = crc32(&checked);
        h.extend_from_slice(&c.to_le_bytes());
        b.extend(h);
        b.push(*seq as u8);
    }
    if torn {
        b.extend_from_slice(&[7, 8, 9]);
    }
    b
}
fn temp() -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "wal-inspector-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn merges_clean_gap_overlap_and_torn_segments_without_mutation() {
    let dir = temp();
    fs::write(dir.join("a.wal"), segment(1, &[1, 2], false)).unwrap();
    fs::write(dir.join("b.wal"), segment(2, &[3, 4], false)).unwrap();
    fs::write(dir.join("gap.wal"), segment(3, &[7], false)).unwrap();
    fs::write(dir.join("overlap.wal"), segment(4, &[4, 5], true)).unwrap();
    let before = fs::read_dir(&dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (e.file_name(), fs::read(e.path()).unwrap())
        })
        .collect::<Vec<_>>();
    let specs = ["a.wal", "b.wal", "gap.wal", "overlap.wal"].map(|path| SegmentSpec {
        path: path.into(),
        ordinal: None,
    });
    let report = inspect_segments(&specs, &dir, Limits::default()).unwrap();
    assert_eq!(report.recovery_boundary, Some(5));
    assert!(report
        .sequence_gaps
        .iter()
        .any(|g| g.after == 5 && g.before == 7));
    assert_eq!(report.duplicate_sequences, vec![4]);
    assert_eq!(report.segments[3].truncated_tail_bytes, 3);
    assert!(report.segments[3]
        .findings
        .contains(&"truncated_record_header".into()));
    let after = fs::read_dir(&dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (e.file_name(), fs::read(e.path()).unwrap())
        })
        .collect::<Vec<_>>();
    assert_eq!(before, after);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rejects_bad_record_checksum_and_enforces_limits() {
    let dir = temp();
    let mut data = segment(1, &[1, 2], false);
    data[32] ^= 0x80;
    fs::write(dir.join("bad.wal"), data).unwrap();
    let report = inspect_segments(
        &[SegmentSpec {
            path: "bad.wal".into(),
            ordinal: None,
        }],
        &dir,
        Limits {
            max_records: 1,
            ..Limits::default()
        },
    )
    .unwrap();
    assert!(!report.segments[0].records[0].checksum_valid);
    assert_eq!(report.recovery_boundary, None);
    assert!(report.limits_reached.contains(&"max_records".into()));
    fs::remove_dir_all(dir).unwrap();
}
