use token_offset_alignment::{validate, AlignmentMap, ByteSpan, Token, TokenOffset, Utf8Assembler};

#[test]
fn split_multibyte_codepoint_keeps_absolute_byte_coordinates() {
    let mut a = Utf8Assembler::default();
    assert!(a.push("é".as_bytes()[..1].as_ref()).unwrap().is_empty());
    let out = a.push("é".as_bytes()[1..].as_ref()).unwrap();
    assert_eq!(out[0].text, "é");
    assert_eq!(out[0].source, ByteSpan { start: 0, end: 2 });
    a.finish().unwrap();
}
#[test]
fn expanded_normalization_maps_to_whole_source_character() {
    let map = AlignmentMap::new(vec![
        token_offset_alignment::Mapping {
            normalized: ByteSpan { start: 0, end: 1 },
            source: ByteSpan { start: 0, end: 2 },
        },
        token_offset_alignment::Mapping {
            normalized: ByteSpan { start: 1, end: 2 },
            source: ByteSpan { start: 0, end: 2 },
        },
    ])
    .unwrap();
    assert_eq!(
        map.map(ByteSpan { start: 0, end: 2 }),
        Some(ByteSpan { start: 0, end: 2 })
    );
}
#[test]
fn reports_gaps_overlaps_and_coverage() {
    let tokens = vec![
        Token {
            id: 1,
            text: "a".into(),
            offset: TokenOffset::Valid(ByteSpan { start: 0, end: 2 }),
        },
        Token {
            id: 2,
            text: "b".into(),
            offset: TokenOffset::Valid(ByteSpan { start: 1, end: 3 }),
        },
    ];
    let report = validate(&tokens, 4);
    assert_eq!(
        report.covered,
        vec![ByteSpan { start: 0, end: 2 }, ByteSpan { start: 2, end: 3 }]
    );
    assert_eq!(report.overlaps, vec![ByteSpan { start: 1, end: 2 }]);
    assert_eq!(report.gaps, vec![ByteSpan { start: 3, end: 4 }]);
}
