use streaming_multipart_parser::{Event, Limits, Parser};

fn sample() -> Vec<u8> {
    b"--bench\r\nContent-Disposition: form-data; name=\"upload\"\r\n\r\nstreamed payload\r\n--bench--\r\n".to_vec()
}
fn main() {
    let body = sample();
    let mut checked = 0usize;
    let mut peak = 0usize;
    let mut final_event_counts = [0usize; 4];
    for split in 0..=body.len() {
        let mut parser = Parser::new(b"bench", Limits::default()).expect("valid boundary");
        let mut payload = Vec::new();
        let mut event_counts = [0usize; 4];
        for chunk in [&body[..split], &body[split..]] {
            parser
                .feed(chunk, |event| {
                    match event {
                        Event::PartBegin { .. } => event_counts[0] += 1,
                        Event::Data(bytes) => {
                            event_counts[1] += 1;
                            payload.extend_from_slice(bytes);
                        }
                        Event::PartEnd => event_counts[2] += 1,
                        Event::Complete => event_counts[3] += 1,
                    }
                    true
                })
                .expect("valid fixture");
            peak = peak.max(parser.buffered_bytes());
        }
        parser.finish().expect("complete fixture");
        assert_eq!(payload, b"streamed payload");
        assert!(peak <= Limits::default().max_header_bytes + b"--bench\r\n\r\n--bench--\r\n".len());
        final_event_counts = event_counts;
        checked += 1;
    }
    println!("valid fixture: {checked} two-chunk split positions; events [begin, data, end, complete] = {final_event_counts:?}; parser peak = {peak} bytes (header + boundary state)");
    let mut parser = Parser::new(b"bench", Limits::default()).unwrap();
    let malformed = b"--bench\r\nX: y\r\n\r\nx\r\n--benchZZ";
    assert!(parser.feed(malformed, |_| true).is_err());
    let mut limits = Limits {
        max_field_bytes: 4,
        ..Limits::default()
    };
    limits.max_aggregate_bytes = 4;
    let mut parser = Parser::new(b"bench", limits).unwrap();
    let over_limit = b"--bench\r\nX: y\r\n\r\n12345\r\n--bench--";
    assert!(parser.feed(over_limit, |_| true).is_err());
    println!("malformed terminator: rejected; field/aggregate limit overrun: rejected");
    let mut parser = Parser::new(b"bench", Limits::default()).unwrap();
    let mut large = b"--bench\r\nX: y\r\n\r\n".to_vec();
    large.resize(1024 * 1024 + 20, b'x');
    large.extend_from_slice(b"\r\n--bench--\r\n");
    let mut peak = 0;
    for chunk in large.chunks(4096) {
        parser.feed(chunk, |_| true).expect("large valid fixture");
        peak = peak.max(parser.buffered_bytes());
    }
    parser.finish().expect("large fixture complete");
    assert!(peak <= Limits::default().max_header_bytes + b"\r\n--bench".len() + 8);
    println!("1 MiB payload: parser peak retained {peak} bytes across 4 KiB feeds");
}
