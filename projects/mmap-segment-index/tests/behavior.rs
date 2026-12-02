use mmap_segment_index::{write_segment, Record, Segment, SegmentError, WriterConfig};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct TempFile(PathBuf);
impl TempFile {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!("mmap-segment-{}-{id}.seg", std::process::id())))
    }
}
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn row(key: &str, value: &str) -> Record {
    Record {
        key: key.as_bytes().to_vec(),
        value: value.as_bytes().to_vec(),
    }
}

#[test]
fn point_and_bidirectional_ranges_match_sorted_reference() {
    let path = TempFile::new();
    let expected: Vec<_> = (0..100)
        .map(|i| row(&format!("k{i:03}"), &format!("v{i}")))
        .collect();
    write_segment(&path.0, &expected, WriterConfig { block_size: 80 }).unwrap();
    let seg = Segment::open(&path.0).unwrap();
    for r in &expected {
        assert_eq!(seg.get(&r.key).unwrap(), Some(r.value.clone()));
    }
    assert_eq!(seg.get(b"k100").unwrap(), None);
    let bounds = b"k020".to_vec()..b"k080".to_vec();
    assert_eq!(seg.range(bounds.clone(), 7).unwrap(), expected[20..27]);
    assert_eq!(
        seg.range_reverse(bounds, 7).unwrap(),
        expected[73..80].iter().rev().cloned().collect::<Vec<_>>()
    );
    assert!(matches!(
        seg.range(b"z".to_vec()..b"a".to_vec(), 5),
        Err(SegmentError::Invalid(_))
    ));
}

#[test]
fn empty_segment_and_limits_round_trip() {
    let path = TempFile::new();
    write_segment(&path.0, &[], WriterConfig::default()).unwrap();
    let seg = Segment::open_with_limits(&path.0, 0, 4096).unwrap();
    assert_eq!(seg.metadata().entries, 0);
    assert_eq!(seg.get(b"a").unwrap(), None);
    assert!(matches!(
        Segment::open_with_limits(&path.0, 0, 1),
        Err(SegmentError::Limit(_))
    ));
}

#[test]
fn rejects_bad_input_and_detects_corruption() {
    let path = TempFile::new();
    let rows = vec![row("a", "x"), row("b", "y")];
    write_segment(&path.0, &rows, WriterConfig { block_size: 64 }).unwrap();
    assert!(write_segment(
        &path.0,
        &[rows[1].clone(), rows[0].clone()],
        WriterConfig::default()
    )
    .is_err());
    assert!(write_segment(&path.0, &[row("", "empty")], WriterConfig::default()).is_err());
    let mut bytes = std::fs::read(&path.0).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&path.0, bytes).unwrap();
    assert!(Segment::open(&path.0).is_err());
}

#[test]
fn cli_build_get_range_and_inspect_workflow() {
    let input = TempFile::new();
    let segment = TempFile::new();
    std::fs::write(&input.0, "a\tone\nb\ttwo\nc\tthree\n").unwrap();
    let binary = env!("CARGO_BIN_EXE_mmap-segment-index");
    let built = std::process::Command::new(binary)
        .args([
            "build",
            input.0.to_str().unwrap(),
            segment.0.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(built.status.success());
    let got = std::process::Command::new(binary)
        .args(["get", segment.0.to_str().unwrap(), "b"])
        .output()
        .unwrap();
    assert!(got.status.success());
    assert_eq!(String::from_utf8(got.stdout).unwrap().trim(), "two");
    let ranged = std::process::Command::new(binary)
        .args([
            "range",
            segment.0.to_str().unwrap(),
            "a",
            "c",
            "--limit",
            "5",
        ])
        .output()
        .unwrap();
    assert!(ranged.status.success());
    assert_eq!(
        String::from_utf8(ranged.stdout).unwrap(),
        "a\tone\nb\ttwo\n"
    );
    let inspected = std::process::Command::new(binary)
        .args(["inspect", segment.0.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(inspected.status.success());
    assert!(String::from_utf8(inspected.stdout)
        .unwrap()
        .contains("\"entries\": 3"));
}
