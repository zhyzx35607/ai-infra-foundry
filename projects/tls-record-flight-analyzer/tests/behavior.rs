use tls_record_flight_analyzer::{Analyzer, Direction, Limits};

fn record(content_type: u8, version: u16, payload: &[u8]) -> Vec<u8> {
    let length = u16::try_from(payload.len()).expect("test payload fits TLS record length");
    let mut bytes = vec![content_type, (version >> 8) as u8, version as u8];
    bytes.extend_from_slice(&length.to_be_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

fn handshake(message_type: u8, body: &[u8]) -> Vec<u8> {
    let length = u32::try_from(body.len()).expect("test body fits handshake length");
    let mut bytes = vec![message_type];
    bytes.extend_from_slice(&length.to_be_bytes()[1..]);
    bytes.extend_from_slice(body);
    bytes
}

#[test]
fn incrementally_frames_records_and_reassembles_a_fragmented_handshake() {
    let message = handshake(1, &[0xaa, 0xbb, 0xcc]);
    let first = record(22, 0x0301, &message[..2]);
    let second = record(22, 0x0303, &message[2..]);
    let mut analyzer = Analyzer::new(Limits::default());

    // Split both the first TLS header and its payload across feed calls.
    analyzer
        .feed(Direction::ClientToServer, &first[..2])
        .unwrap();
    analyzer
        .feed(Direction::ClientToServer, &first[2..6])
        .unwrap();
    analyzer
        .feed(Direction::ClientToServer, &first[6..])
        .unwrap();
    analyzer
        .feed(Direction::ClientToServer, &second[..])
        .unwrap();

    let summary = analyzer.finish();
    assert_eq!(summary.records.len(), 2);
    assert_eq!(summary.records[0].version, 0x0301);
    assert_eq!(summary.records[0].length, 2);
    assert_eq!(summary.records[0].offset, 0);
    assert_eq!(summary.records[1].length, 5);
    assert_eq!(summary.records[1].offset, 7);
    assert_eq!(summary.flights.len(), 1);
    let message = &summary.flights[0].messages[0];
    assert_eq!(message.message_type, 1);
    assert_eq!(message.length, 3);
    assert_eq!(message.record_count, 2);
    assert!(message.fragmented);
    assert_eq!((message.record_start, message.record_end), (1, 2));
}

#[test]
fn groups_handshake_turns_and_keeps_multiple_messages_in_one_record() {
    let mut client_payload = handshake(1, &[1]);
    client_payload.extend_from_slice(&handshake(11, &[2, 3]));
    let mut analyzer = Analyzer::new(Limits::default());
    analyzer
        .feed(
            Direction::ClientToServer,
            &record(22, 0x0303, &client_payload),
        )
        .unwrap();
    analyzer
        .feed(
            Direction::ServerToClient,
            &record(22, 0x0303, &handshake(2, &[4])),
        )
        .unwrap();
    analyzer
        .feed(
            Direction::ClientToServer,
            &record(22, 0x0303, &handshake(4, &[5])),
        )
        .unwrap();

    let summary = analyzer.finish();
    assert_eq!(summary.flights.len(), 3);
    assert_eq!(summary.flights[0].direction, Direction::ClientToServer);
    assert_eq!(summary.flights[0].messages.len(), 2);
    assert_eq!(summary.flights[1].direction, Direction::ServerToClient);
    assert_eq!(summary.flights[1].messages[0].message_type, 2);
    assert_eq!(summary.flights[2].direction, Direction::ClientToServer);
}

#[test]
fn reports_unknown_messages_and_both_record_and_handshake_truncation() {
    let mut analyzer = Analyzer::new(Limits::default());
    analyzer
        .feed(
            Direction::ClientToServer,
            &record(22, 0x0303, &handshake(250, &[])),
        )
        .unwrap();
    // A complete record with a handshake header declaring three body bytes,
    // followed by only one body byte.
    analyzer
        .feed(
            Direction::ServerToClient,
            &record(22, 0x0303, &[1, 0, 0, 3, 0xaa]),
        )
        .unwrap();
    // A partial next TLS record header.
    analyzer
        .feed(Direction::ClientToServer, &[22, 3, 3, 0])
        .unwrap();

    let summary = analyzer.finish();
    let kinds: Vec<_> = summary
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.kind.as_str())
        .collect();
    assert!(kinds.contains(&"unknown_handshake_message"));
    assert!(kinds.contains(&"truncated_handshake"));
    assert!(kinds.contains(&"truncated_record"));
}

#[test]
fn does_not_reassemble_a_handshake_across_an_intervening_record_type() {
    let mut analyzer = Analyzer::new(Limits::default());
    analyzer
        .feed(Direction::ClientToServer, &record(22, 0x0303, &[1, 0]))
        .unwrap();
    analyzer
        .feed(Direction::ClientToServer, &record(23, 0x0303, &[0xaa]))
        .unwrap();
    analyzer
        .feed(
            Direction::ClientToServer,
            &record(22, 0x0303, &[0, 3, 0xaa]),
        )
        .unwrap();

    let summary = analyzer.finish();
    assert!(summary.flights.is_empty());
    assert!(summary
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.kind == "interrupted_handshake"));
}

#[test]
fn rejects_record_message_and_total_input_limits() {
    let record_limited = Limits {
        max_record_size: 2,
        ..Limits::default()
    };
    let mut analyzer = Analyzer::new(record_limited);
    assert!(analyzer
        .feed(Direction::ClientToServer, &record(23, 0x0303, &[1, 2, 3]))
        .is_err());
    assert!(matches!(
        analyzer.feed(Direction::ClientToServer, &[]),
        Err(tls_record_flight_analyzer::AnalyzeError::Failed)
    ));
    assert!(analyzer
        .finish()
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.kind == "analysis_aborted"));

    let message_limited = Limits {
        max_message_size: 2,
        ..Limits::default()
    };
    let mut analyzer = Analyzer::new(message_limited);
    assert!(analyzer
        .feed(
            Direction::ClientToServer,
            &record(22, 0x0303, &handshake(1, &[1, 2, 3])),
        )
        .is_err());

    let input_limited = Limits {
        max_total_input: 4,
        ..Limits::default()
    };
    let mut analyzer = Analyzer::new(input_limited);
    assert!(analyzer
        .feed(Direction::ServerToClient, &[22, 3, 3, 0, 0])
        .is_err());

    let record_count_limited = Limits {
        max_record_count: 1,
        ..Limits::default()
    };
    let mut analyzer = Analyzer::new(record_count_limited);
    let mut two_empty_records = record(23, 0x0303, &[]);
    two_empty_records.extend_from_slice(&record(23, 0x0303, &[]));
    assert!(analyzer
        .feed(Direction::ClientToServer, &two_empty_records)
        .is_err());

    let message_count_limited = Limits {
        max_handshake_message_count: 1,
        ..Limits::default()
    };
    let mut analyzer = Analyzer::new(message_count_limited);
    let mut two_messages = handshake(1, &[]);
    two_messages.extend_from_slice(&handshake(2, &[]));
    assert!(analyzer
        .feed(
            Direction::ClientToServer,
            &record(22, 0x0303, &two_messages),
        )
        .is_err());
}
