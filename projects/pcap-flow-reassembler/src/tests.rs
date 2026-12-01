use super::*;

fn ep(address: &str, port: u16) -> Endpoint {
    Endpoint {
        address: address.into(),
        port,
    }
}

#[test]
fn reorders_duplicates_overlaps_reports_gaps_and_stays_bounded() {
    let mut r = Reassembler::new(ReassemblyLimits {
        max_flows: 3,
        max_bytes_per_flow: 8,
        max_total_bytes: 12,
    });
    let a = ep("10.0.0.1", 1000);
    let b = ep("10.0.0.2", 80);
    r.ingest(a.clone(), b.clone(), 110, false, b"g");
    r.ingest(a.clone(), b.clone(), 100, false, b"abc");
    r.ingest(a.clone(), b.clone(), 100, false, b"abc");
    r.ingest(a.clone(), b.clone(), 102, false, b"ZZ");
    r.ingest(a.clone(), b.clone(), 104, false, b"x");
    assert!(r.retained_bytes() <= 12);
    let s = r.finish().remove(0);
    assert_eq!(s.bytes, b"abcZxg");
    assert!(s
        .events
        .iter()
        .any(|e| matches!(e, Event::Retransmission { .. })));
    assert!(s.events.iter().any(|e| matches!(e, Event::Overlap { .. })));
    assert!(s
        .events
        .iter()
        .any(|e| matches!(e, Event::OutOfOrder { .. })));
    let mut sparse = Reassembler::new(ReassemblyLimits::default());
    sparse.ingest(a.clone(), b.clone(), 1, false, b"a");
    sparse.ingest(a, b, 4, false, b"b");
    let sparse = sparse.finish().remove(0);
    assert!(sparse
        .events
        .iter()
        .any(|e| matches!(e, Event::Gap { start: 2, end: 4 })));
}

#[test]
fn pcap_checks_lengths_and_reads_synthetic_record() {
    let mut bytes = vec![
        0xd4, 0xc3, 0xb2, 0xa1, 2, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 1, 0, 0, 0,
    ];
    bytes.extend([1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 3, 0, 0, 0, 1, 2, 3]);
    let (link, records) = read_all(&bytes[..], Limits::default()).unwrap();
    assert_eq!(link, 1);
    assert_eq!(records[0].data, [1, 2, 3]);
}

#[test]
fn flow_limits_trim_retained_storage() {
    let mut r = Reassembler::new(ReassemblyLimits {
        max_flows: 1,
        max_bytes_per_flow: 2,
        max_total_bytes: 2,
    });
    let a = ep("a", 1);
    let b = ep("b", 2);
    r.ingest(a.clone(), b.clone(), 1, false, b"abcd");
    assert!(r.retained_bytes() <= 2);
}

#[cfg(test)]
mod include_tests {}
