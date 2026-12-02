use prefix_compressed_record_codec::{Encoder, EncoderConfig, Error, IndexedReader, Limits};

fn sample(n: usize) -> Vec<(Vec<u8>, Vec<u8>)> {
    (0..n)
        .map(|i| {
            (
                format!("tenant/alpha/{i:05}").into_bytes(),
                format!("payload-{i}").into_bytes(),
            )
        })
        .collect()
}
fn encoded(n: usize) -> Vec<u8> {
    let mut e = Encoder::new(
        Vec::new(),
        EncoderConfig {
            block_records: 7,
            restart_interval: 3,
            ..EncoderConfig::default()
        },
    )
    .unwrap();
    for (k, v) in sample(n) {
        e.push(&k, &v).unwrap();
    }
    e.finish().unwrap()
}

#[test]
fn round_trip_lookup_and_range() {
    let bytes = encoded(31);
    let r = IndexedReader::open(bytes.as_slice(), Limits::default()).unwrap();
    r.verify().unwrap();
    assert_eq!(r.block_count(), 5);
    let k = b"tenant/alpha/00017";
    assert_eq!(r.lookup(k).unwrap().unwrap().value, b"payload-17");
    let got = r
        .range(b"tenant/alpha/00009", b"tenant/alpha/00012")
        .unwrap();
    assert_eq!(got.len(), 4);
}
#[test]
fn checksum_failure_is_localized() {
    let mut bytes = encoded(21);
    let block0 = 10usize;
    bytes[block0 + 25] ^= 0x40;
    let r = IndexedReader::open(bytes.as_slice(), Limits::default()).unwrap();
    assert!(matches!(
        r.lookup(b"tenant/alpha/00000"),
        Err(Error::Checksum { block: 0 })
    ));
    assert!(r.lookup(b"tenant/alpha/00014").unwrap().is_some());
}
#[test]
fn limits_and_sorted_input_are_enforced() {
    let mut cfg = EncoderConfig::default();
    cfg.limits.max_key_size = 3;
    let mut e = Encoder::new(Vec::new(), cfg).unwrap();
    assert!(matches!(
        e.push(b"long", b"v"),
        Err(Error::Limit("key size"))
    ));
    let mut e = Encoder::new(Vec::new(), EncoderConfig::default()).unwrap();
    e.push(b"b", b"").unwrap();
    assert!(matches!(e.push(b"a", b""), Err(Error::Invalid(_))));
}
