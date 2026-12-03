use bounded_hpack_codec::{Decoder, Encoder, Header, Limits};

fn header_blocks() -> [Vec<Header>; 2] {
    [
        vec![
            Header::new(b":method".to_vec(), b"GET".to_vec()),
            Header::new(b"x-interoperability".to_vec(), b"first-value".to_vec()),
        ],
        vec![
            Header::new(b"x-interoperability".to_vec(), b"first-value".to_vec()),
            Header::new(b"x-follow-up".to_vec(), b"second-value".to_vec()),
        ],
    ]
}

fn reference_headers(headers: &[Header]) -> Vec<(Vec<u8>, Vec<u8>)> {
    headers
        .iter()
        .map(|header| (header.name.clone(), header.value.clone()))
        .collect()
}

#[test]
fn cross_decodes_stateful_blocks_with_independent_codec() {
    let blocks = header_blocks();

    let mut codec_encoder = Encoder::new(Limits::default());
    let mut reference_decoder = hpack::Decoder::new();
    for headers in &blocks {
        let encoded = codec_encoder.encode(headers).unwrap();
        assert_eq!(
            reference_decoder.decode(&encoded).unwrap(),
            reference_headers(headers)
        );
    }

    let mut reference_encoder = hpack::Encoder::new();
    let mut codec_decoder = Decoder::new(Limits::default());
    for headers in &blocks {
        let encoded = reference_encoder.encode(
            headers
                .iter()
                .map(|header| (header.name.as_slice(), header.value.as_slice())),
        );
        assert_eq!(codec_decoder.decode(&encoded).unwrap(), *headers);
    }
}
