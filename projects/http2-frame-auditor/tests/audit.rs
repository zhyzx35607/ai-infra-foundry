use http2_frame_auditor::{Analyzer, Config, Decoder, Event};
fn wire(t: u8, flags: u8, id: u32, p: &[u8]) -> Vec<u8> {
    let n = p.len();
    let mut b = vec![
        (n >> 16) as u8,
        (n >> 8) as u8,
        n as u8,
        t,
        flags,
        0,
        0,
        0,
        0,
    ];
    b[5..9].copy_from_slice(&id.to_be_bytes());
    b.extend_from_slice(p);
    b
}
#[test]
fn fragmented_frames_and_stream_lifecycle() {
    let mut bytes = wire(1, 1, 1, &[1]);
    bytes.extend(wire(0, 0, 1, &[]));
    let mut d = Decoder::new(Config::default());
    let mut ev = vec![];
    for c in bytes.chunks(2) {
        ev.extend(d.feed(c))
    }
    ev.extend(d.finish());
    let mut a = Analyzer::new(Config::default());
    for e in ev {
        if let Event::Frame(f) = e {
            a.process(&f)
        }
    }
    assert_eq!(a.summary().frames, 2);
    assert_eq!(a.findings()[0].code, "frame_on_closed_stream");
}
#[test]
fn oversized_and_truncated_are_bounded_and_diagnosed() {
    let mut d = Decoder::new(Config {
        max_frame_size: 2,
        ..Config::default()
    });
    let e = d.feed(&wire(0, 0, 1, &[0; 3]));
    assert!(matches!(&e[0],Event::Finding(f) if f.code=="frame_size_exceeded"));
    let mut d = Decoder::new(Config::default());
    d.feed(&[0, 0, 4, 0, 0, 0, 0, 0, 1, 0]);
    assert_eq!(
        d.finish()[0],
        Event::Finding(http2_frame_auditor::Finding {
            offset: 0,
            code: "truncated_payload",
            stream_id: Some(1),
            message: "received 1 of 4 payload bytes".into()
        })
    );
}
#[test]
fn control_frame_constraints_have_stable_codes() {
    let mut a = Analyzer::new(Config::default());
    for f in [
        wire(4, 0, 1, &[]),
        wire(6, 0, 0, &[0; 7]),
        wire(8, 0, 0, &[0; 4]),
    ] {
        let mut d = Decoder::new(Config::default());
        if let Event::Frame(frame) = d.feed(&f).remove(0) {
            a.process(&frame)
        }
    }
    assert_eq!(
        a.findings().iter().map(|f| f.code).collect::<Vec<_>>(),
        vec!["invalid_stream_id", "invalid_ping", "zero_window_update"]
    );
}
