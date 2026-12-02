use lsm_compaction_simulator::report::{read_reports, write_reports, ReadReportsError};
use lsm_compaction_simulator::{Config, Operation, Simulator, WorkloadRecord, FORMAT_VERSION};
use std::io::Cursor;

#[test]
fn report_jsonl_round_trip_preserves_metrics_and_line_count() {
    let mut simulator = Simulator::new(Config::default()).unwrap();
    let first = simulator
        .apply(&WorkloadRecord {
            version: FORMAT_VERSION,
            tick: 1,
            operation: Operation::Ingest {
                bytes: 128,
                tombstone_bytes: 16,
                min_key: 0,
                max_key: u64::MAX,
            },
        })
        .unwrap();
    let second = simulator
        .apply(&WorkloadRecord {
            version: FORMAT_VERSION,
            tick: 2,
            operation: Operation::Query { key: 10 },
        })
        .unwrap();

    let mut encoded = Vec::new();
    write_reports(&mut encoded, &[first, second]).unwrap();
    assert_eq!(encoded.iter().filter(|byte| **byte == b'\n').count(), 2);
    let decoded = read_reports(Cursor::new(encoded)).unwrap();
    assert_eq!(decoded.len(), 2);
    assert_eq!(decoded[0].ingested_bytes, 128);
    assert_eq!(decoded[0].live_bytes, 96);
    assert_eq!(decoded[1].read_bytes, 128);
    assert_eq!(decoded[1].read_fanout, 1.0);
}

#[test]
fn report_reader_rejects_unsupported_version_and_blank_lines() {
    let simulator = Simulator::new(Config::default()).unwrap();
    let mut report = simulator.report();
    report.version = FORMAT_VERSION + 1;
    let encoded = serde_json::to_vec(&report).unwrap();
    assert!(matches!(
        read_reports(Cursor::new(encoded)),
        Err(ReadReportsError::UnsupportedVersion { line: 1, .. })
    ));
    assert!(matches!(
        read_reports(Cursor::new(b"\n")),
        Err(ReadReportsError::InvalidLine { line: 1, .. })
    ));
}
