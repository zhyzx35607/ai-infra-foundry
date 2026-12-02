use http2_flow_auditor::{Analyzer, Config, DecodeEvent, Decoder, Frame};

fn wire(kind: u8, flags: u8, id: u32, payload: &[u8]) -> Vec<u8> {
    let n = payload.len();
    let mut b = vec![
        (n >> 16) as u8,
        (n >> 8) as u8,
        n as u8,
        kind,
        flags,
        0,
        0,
        0,
        0,
    ];
    b[5..9].copy_from_slice(&id.to_be_bytes());
    b.extend_from_slice(payload);
    b
}
fn frames(events: Vec<DecodeEvent>) -> Vec<Frame> {
    events
        .into_iter()
        .filter_map(|e| {
            if let DecodeEvent::Frame(f) = e {
                Some(f)
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn incremental_interleaved_streams_and_window_updates() {
    let mut bytes = wire(0, 0, 1, &[0; 5]);
    bytes.extend(wire(0, 0, 3, &[0; 7]));
    bytes.extend(wire(8, 0, 0, &[0, 0, 0, 12]));
    let mut d = Decoder::new(Config::default());
    let mut fs = Vec::new();
    for part in bytes.chunks(4) {
        fs.extend(frames(d.feed(part)));
    }
    fs.extend(frames(d.finish()));
    assert_eq!(fs.len(), 3);
    assert_eq!(fs[1].offset, 14);
    let mut a = Analyzer::new(Config::default());
    for f in &fs {
        a.process(f);
    }
    let (conn, streams) = a.windows();
    assert_eq!(conn, 65_535);
    assert_eq!(streams[&1].window, 65_530);
    assert_eq!(streams[&3].window, 65_528);
}

#[test]
fn malformed_input_and_overflow_are_offset_diagnosed() {
    let mut d = Decoder::new(Config {
        max_frame_size: 4,
        ..Config::default()
    });
    let events = d.feed(&wire(0, 0, 1, &[0; 5]));
    assert!(
        matches!(&events[0],DecodeEvent::Finding(f) if f.code=="frame_size_exceeded"&&f.offset==0)
    );
    let f = Frame {
        offset: 77,
        length: 4,
        frame_type: 8,
        flags: 0,
        stream_id: 0,
        payload: 0x7fff_ffffu32.to_be_bytes().to_vec(),
    };
    let mut a = Analyzer::new(Config {
        initial_window: 65_535,
        ..Config::default()
    });
    a.process(&f);
    assert!(a
        .findings()
        .iter()
        .any(|x| x.code == "connection_window_overflow" && x.offset == 77));
}

#[test]
fn padded_data_consumes_padding_and_reports_truncation() {
    let data = wire(0, 0x8, 1, &[2, 9, 9]);
    let mut d = Decoder::new(Config::default());
    let fs = frames(d.feed(&data));
    let mut a = Analyzer::new(Config::default());
    a.process(&fs[0]);
    assert_eq!(a.summary().data_bytes, 3);
    let mut d = Decoder::new(Config::default());
    d.feed(&[0, 0, 0, 0]);
    assert!(d
        .finish()
        .iter()
        .any(|e| matches!(e,DecodeEvent::Finding(f) if f.code=="truncated_header")));
}
