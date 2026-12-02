use std::io::Cursor;
use wal_recovery_auditor::{audit, encode_record, ByteOrder, Checksum, Format, Limits};

fn format() -> Format {
    Format {
        length_bytes: 2,
        sequence_bytes: 4,
        checksum_bytes: 4,
        checksum: Checksum::Crc32,
        byte_order: ByteOrder::BigEndian,
        max_record_bytes: 64,
    }
}
fn log(sequences: &[u64]) -> Vec<u8> {
    sequences
        .iter()
        .flat_map(|seq| encode_record(*seq, format!("payload-{seq}").as_bytes(), format()).unwrap())
        .collect()
}
fn inspect(bytes: &[u8]) -> wal_recovery_auditor::Audit {
    audit(Cursor::new(bytes), format(), Limits::default()).unwrap()
}

#[test]
fn classifies_clean_and_every_cut_of_final_record() {
    let bytes = log(&[7, 8]);
    assert_eq!(inspect(&bytes).classification, "clean_eof");
    let first_len = encode_record(7, b"payload-7", format()).unwrap().len();
    for cut in first_len + 1..bytes.len() {
        let report = inspect(&bytes[..cut]);
        assert_eq!(report.valid_records, 1, "cut={cut}");
        assert_eq!(report.valid_prefix_bytes, first_len as u64);
        assert_eq!(report.truncation_offset, Some(first_len as u64));
        assert!(
            matches!(
                report.classification.as_str(),
                "torn_final_header" | "torn_final_payload"
            ),
            "cut={cut}: {}",
            report.classification
        );
    }
}

#[test]
fn distinguishes_gaps_corruption_and_size_abuse_without_truncating() {
    let gap = inspect(&log(&[10, 12]));
    assert_eq!(gap.classification, "sequence_gap");
    assert_eq!(gap.repair_plan.verified_truncation_offset, None);
    assert!(gap.repair_plan.requires_operator_decision);
    let mut damaged = log(&[1, 2, 3]);
    let second = encode_record(1, b"payload-1", format()).unwrap().len();
    damaged[second + 6] ^= 1;
    let corruption = inspect(&damaged);
    assert_eq!(corruption.classification, "checksum_corruption");
    assert_eq!(corruption.valid_records, 1);
    assert_eq!(corruption.damage_offset, Some(second as u64));
    let oversized = encode_record(
        1,
        &[0; 65],
        Format {
            max_record_bytes: 128,
            ..format()
        },
    )
    .unwrap();
    let report = inspect(&oversized);
    assert_eq!(report.classification, "oversized_record");
}

#[test]
fn rejects_invalid_format_and_enforces_resource_bounds() {
    let invalid = Format {
        length_bytes: 0,
        ..format()
    };
    assert!(audit(Cursor::new([]), invalid, Limits::default()).is_err());
    let bytes = log(&[1, 2]);
    let error = audit(
        Cursor::new(bytes),
        format(),
        Limits {
            max_file_bytes: 1,
            max_records: 100,
        },
    )
    .unwrap_err();
    assert!(error.to_string().contains("max_file_bytes"));
}
