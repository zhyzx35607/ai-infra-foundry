use sqlite_wal_inspector::{inspect, inspect_with_limits, InspectError, Limits};
use std::io::Cursor;

const PAGE: usize = 512;

fn sum(bytes: &[u8], mut a: u32, mut b: u32) -> (u32, u32) {
    for pair in bytes.as_chunks::<8>().0 {
        a = a
            .wrapping_add(u32::from_le_bytes(pair[..4].try_into().unwrap()))
            .wrapping_add(b);
        b = b
            .wrapping_add(u32::from_le_bytes(pair[4..].try_into().unwrap()))
            .wrapping_add(a);
    }
    (a, b)
}

fn fixture(tail: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    for word in [0x377f0682u32, 3_007_000, PAGE as u32, 1, 17, 19] {
        bytes.extend_from_slice(&word.to_be_bytes());
    }
    let mut rolling = sum(&bytes, 0, 0);
    bytes.extend_from_slice(&rolling.0.to_be_bytes());
    bytes.extend_from_slice(&rolling.1.to_be_bytes());
    for (index, commit) in [(1u32, 0u32), (2, 2), (3, 0)] {
        let mut frame = Vec::new();
        frame.extend_from_slice(&index.to_be_bytes());
        frame.extend_from_slice(&commit.to_be_bytes());
        frame.extend_from_slice(&17u32.to_be_bytes());
        frame.extend_from_slice(&19u32.to_be_bytes());
        let page = vec![index as u8; PAGE];
        let mut encoded = frame[..8].to_vec();
        encoded.extend_from_slice(&page);
        let actual = sum(&encoded, rolling.0, rolling.1);
        let mut full = frame[..16].to_vec();
        full.extend_from_slice(&actual.0.to_be_bytes());
        full.extend_from_slice(&actual.1.to_be_bytes());
        full.extend_from_slice(&page);
        if tail == "salt" && index == 3 {
            full[8] ^= 1;
        }
        if tail == "bad-checksum" && index == 3 {
            full[24 + 4] ^= 1;
        }
        bytes.extend_from_slice(&full);
        rolling = actual;
    }
    if tail == "torn" {
        bytes.truncate(bytes.len() - PAGE / 2);
    }
    bytes
}

#[test]
fn reports_latest_commit_and_uncommitted_frames() {
    let report = inspect(Cursor::new(fixture(""))).unwrap();
    assert_eq!(report.valid_frames, 3);
    assert_eq!(report.latest_commit_frame, Some(2));
    assert_eq!(report.committed_page_count, Some(2));
    assert_eq!(report.frames_after_commit, 1);
    assert_eq!(report.commits.len(), 1);
    assert_eq!(report.commits[0].frame, 2);
    assert_eq!(report.valid_ranges[0].start_offset, 32);
    assert_eq!(report.valid_ranges[0].last_frame, 3);
    assert_eq!(report.frames[2].status, "valid");
    assert!(report.diagnostics.is_empty());
}

#[test]
fn diagnoses_torn_salt_and_checksum_tails() {
    let torn = inspect(Cursor::new(fixture("torn"))).unwrap();
    assert_eq!(torn.incomplete_tail_bytes, 24 + PAGE / 2);
    assert_eq!(torn.diagnostics.last().unwrap().kind, "torn_frame");
    assert_eq!(
        torn.incomplete_ranges[0].start_offset,
        32 + 2 * (24 + PAGE) as u64
    );
    let salt = inspect(Cursor::new(fixture("salt"))).unwrap();
    assert_eq!(salt.valid_frames, 2);
    assert_eq!(salt.diagnostics.last().unwrap().kind, "salt_mismatch");
    let bad = inspect(Cursor::new(fixture("bad-checksum"))).unwrap();
    assert_eq!(bad.valid_frames, 2);
    assert_eq!(bad.diagnostics.last().unwrap().kind, "checksum_failure");
}

#[test]
fn rejects_truncated_header_with_exact_length() {
    let error = inspect(Cursor::new([0u8; 7])).unwrap_err();
    assert!(matches!(
        error,
        InspectError::TruncatedHeader { received: 7 }
    ));
}

#[test]
fn applies_frame_and_diagnostic_limits() {
    let report = inspect_with_limits(
        Cursor::new(fixture("bad-checksum")),
        Limits {
            max_file_bytes: u64::MAX,
            max_frames: 2,
            max_diagnostics: 0,
        },
    )
    .unwrap();
    assert_eq!(report.frames_seen, 2);
    assert!(report.diagnostics.is_empty());
    assert_eq!(report.limits_reached, ["max_frames"]);
}

#[test]
fn file_limit_is_not_reported_as_source_truncation() {
    let report = inspect_with_limits(
        Cursor::new(fixture("")),
        Limits {
            max_file_bytes: 32 + 24 + PAGE as u64 / 2,
            max_frames: 10,
            max_diagnostics: 10,
        },
    )
    .unwrap();
    assert_eq!(report.file_bytes_read, 32 + 24 + PAGE as u64 / 2);
    assert_eq!(report.incomplete_tail_bytes, 0);
    assert!(report.diagnostics.is_empty());
    assert_eq!(report.limits_reached, ["max_file_bytes"]);
}

#[test]
fn rejects_limits_that_cannot_fit_the_header() {
    let error = inspect_with_limits(
        Cursor::new(fixture("")),
        Limits {
            max_file_bytes: 31,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert!(matches!(error, InspectError::LimitTooSmall { .. }));
}
