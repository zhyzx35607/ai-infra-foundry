use http2_frame_reassembler::{Analyzer, Direction, StreamState};

const CLIENT_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

fn frame(kind: u8, flags: u8, stream_id: u32, payload: &[u8]) -> Vec<u8> {
    let length = payload.len();
    let mut wire = vec![
        ((length >> 16) & 0xff) as u8,
        ((length >> 8) & 0xff) as u8,
        (length & 0xff) as u8,
        kind,
        flags,
    ];
    wire.extend_from_slice(&stream_id.to_be_bytes());
    wire.extend_from_slice(payload);
    wire
}

fn feed_fragmented(analyzer: &mut Analyzer, direction: Direction, bytes: &[u8], width: usize) {
    for fragment in bytes.chunks(width) {
        analyzer.feed(direction, fragment).unwrap();
    }
}

#[test]
fn fragmented_bidirectional_capture_reconstructs_stream_and_flow_state() {
    let mut analyzer = Analyzer::new();
    let mut client = CLIENT_PREFACE.to_vec();
    client.extend(frame(4, 0, 0, &[])); // Initial client SETTINGS.
    feed_fragmented(&mut analyzer, Direction::ClientToServer, &client, 3);

    let server_settings = [0, 4, 0, 0, 0x80, 0]; // INITIAL_WINDOW_SIZE = 32768.
    analyzer
        .feed(Direction::ServerToClient, &frame(4, 0, 0, &server_settings))
        .unwrap();
    analyzer
        .feed(Direction::ClientToServer, &frame(4, 1, 0, &[])) // ACK.
        .unwrap();
    analyzer
        .feed(Direction::ClientToServer, &frame(1, 4, 1, &[0x82])) // END_HEADERS.
        .unwrap();
    analyzer
        .feed(Direction::ClientToServer, &frame(0, 0x9, 1, &[1, b'x', 0])) // padded + END_STREAM.
        .unwrap();
    analyzer
        .feed(Direction::ServerToClient, &frame(1, 5, 1, &[0x88])) // END_HEADERS + END_STREAM.
        .unwrap();

    let report = analyzer.report();
    assert!(report.connection.client_preface_valid);
    assert_eq!(report.frames.len(), 6);
    assert_eq!(report.frames[0].frame_type, "SETTINGS");
    assert_eq!(report.frames[0].offset, CLIENT_PREFACE.len() as u64);
    assert_eq!(report.frames[3].frame_type, "HEADERS");
    assert_eq!(report.frames[4].length, 3);
    assert_eq!(report.streams.len(), 1);

    let stream = &report.streams[0];
    assert_eq!(stream.stream_id, 1);
    assert_eq!(stream.state, StreamState::Closed);
    assert_eq!(stream.data_bytes, [1, 0]);
    assert_eq!(stream.data_flow_bytes, [3, 0]);
    assert_eq!(stream.send_windows, [32_765, 65_535]);

    let data_delta = report
        .flow_control
        .iter()
        .find(|delta| delta.cause == "DATA")
        .unwrap();
    assert_eq!(data_delta.connection_before, 65_535);
    assert_eq!(data_delta.connection_after, 65_532);
    assert_eq!(data_delta.stream_before, Some(32_768));
    assert_eq!(data_delta.stream_after, Some(32_765));
    assert!(report.violations.is_empty());

    let first_json = serde_json::to_vec(&report).unwrap();
    let second_json = serde_json::to_vec(&analyzer.report()).unwrap();
    assert_eq!(first_json, second_json);
}

#[test]
fn invalid_interleaving_padding_and_window_updates_are_reported() {
    let mut analyzer = Analyzer::new();
    // No preface: capture begins at a frame. This header block requires a
    // CONTINUATION before another frame from the client.
    analyzer
        .feed(Direction::ClientToServer, &frame(1, 0, 1, &[0x82]))
        .unwrap();
    analyzer
        .feed(Direction::ClientToServer, &frame(6, 0, 0, &[0; 8]))
        .unwrap(); // Invalidly interleaved PING.
    analyzer
        .feed(Direction::ClientToServer, &frame(0, 8, 1, &[5, b'x']))
        .unwrap(); // Pad Length exceeds the remaining payload.
    analyzer
        .feed(Direction::ClientToServer, &frame(8, 0, 0, &[0; 4]))
        .unwrap(); // Zero increment.
    analyzer
        .feed(
            Direction::ClientToServer,
            &frame(8, 0, 0, &[0x7f, 0xff, 0xff, 0xff]),
        )
        .unwrap(); // Would overflow the current connection window.

    let report = analyzer.report();
    let codes: Vec<&str> = report
        .violations
        .iter()
        .map(|violation| violation.code.as_str())
        .collect();
    assert!(codes.contains(&"continuation_interleaved"));
    assert!(codes.contains(&"invalid_padding_length"));
    assert!(codes.contains(&"zero_window_update"));
    assert!(codes.contains(&"connection_window_overflow"));
    assert_eq!(report.flow_control.len(), 1);
    assert_eq!(report.flow_control[0].cause, "WINDOW_UPDATE");
    assert_eq!(report.connection.connection_windows[1], 65_535);
}

#[test]
fn pushed_streams_obey_reserved_state_concurrency_and_goaway_rules() {
    let mut analyzer = Analyzer::new();
    let mut client = CLIENT_PREFACE.to_vec();
    client.extend(frame(4, 0, 0, &[0, 3, 0, 0, 0, 0])); // MAX_CONCURRENT_STREAMS = 0.
    analyzer.feed(Direction::ClientToServer, &client).unwrap();
    analyzer
        .feed(Direction::ServerToClient, &frame(4, 0, 0, &[]))
        .unwrap();
    analyzer
        .feed(Direction::ClientToServer, &frame(1, 4, 1, &[0x82]))
        .unwrap();
    analyzer
        .feed(
            Direction::ServerToClient,
            &frame(5, 4, 1, &[0, 0, 0, 2, 0x82]),
        )
        .unwrap(); // Push stream 2, which exceeds the client's limit.
    analyzer
        .feed(Direction::ServerToClient, &frame(0, 0, 2, b"x"))
        .unwrap(); // DATA is invalid while pushed stream is reserved.
    assert_eq!(
        analyzer.report().streams[1].state,
        StreamState::ReservedRemote
    );

    analyzer
        .feed(Direction::ServerToClient, &frame(1, 4, 2, &[0x88]))
        .unwrap(); // Response HEADERS transition the pushed stream.
    assert_eq!(
        analyzer.report().streams[1].state,
        StreamState::HalfClosedClient
    );
    analyzer
        .feed(
            Direction::ServerToClient,
            &frame(7, 0, 0, &[0, 0, 0, 2, 0, 0, 0, 0]),
        )
        .unwrap();
    analyzer
        .feed(Direction::ClientToServer, &frame(1, 4, 3, &[0x82]))
        .unwrap(); // New stream after GOAWAY.
    analyzer
        .feed(
            Direction::ServerToClient,
            &frame(7, 0, 0, &[0, 0, 0, 3, 0, 0, 0, 0]),
        )
        .unwrap(); // A later GOAWAY cannot increase last-stream-id.

    let report = analyzer.report();
    let codes: Vec<&str> = report
        .violations
        .iter()
        .map(|violation| violation.code.as_str())
        .collect();
    assert!(codes.contains(&"max_concurrent_streams_exceeded"));
    assert!(codes.contains(&"data_on_reserved_stream"));
    assert!(codes.contains(&"stream_after_goaway"));
    assert!(codes.contains(&"goaway_last_stream_increased"));
}

#[test]
fn finish_reports_incomplete_preface_and_frame_tails() {
    let mut partial_preface = Analyzer::new();
    partial_preface
        .feed(Direction::ClientToServer, &CLIENT_PREFACE[..5])
        .unwrap();
    let preface_report = partial_preface.finish();
    assert_eq!(preface_report.connection.pending_client_preface_bytes, 5);
    assert!(preface_report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "truncated_client_preface"));

    let mut partial_frame = Analyzer::new();
    partial_frame
        .feed(Direction::ClientToServer, &[0, 0, 4, 6, 0])
        .unwrap();
    let frame_report = partial_frame.finish();
    assert_eq!(frame_report.connection.pending_frame_bytes, [5, 0]);
    assert!(frame_report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "truncated_frame"));
}
