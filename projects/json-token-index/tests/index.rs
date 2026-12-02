use json_token_index::{ErrorKind, JsonIndexer, Limits, PathSegment as P, TokenIndex, TokenKind};

fn limits() -> Limits {
    Limits::default()
}
fn parse(input: &[u8]) -> TokenIndex {
    TokenIndex::parse(input, limits()).unwrap()
}

#[test]
fn spans_and_structural_queries_follow_nested_json() {
    let source = br#"{"a\u0062":[{"x":1},true],"ab":null}"#;
    let index = parse(source);
    let found = index
        .lookup(
            source,
            &[P::Key("ab".into()), P::Index(0), P::Key("x".into())],
        )
        .unwrap();
    assert_eq!(found.kind, TokenKind::Number);
    assert_eq!(&source[found.start..found.end], b"1");
    assert_eq!(found.depth, 3);
    let root = &index.tokens()[0];
    assert_eq!(root.start, 0);
    assert_eq!(root.end, source.len());
    assert_eq!(root.subtree_end, index.tokens().len());
    assert_eq!(
        index.lookup(source, &[P::Key("ab".into())]).unwrap().kind,
        TokenKind::Array
    );
}

#[test]
fn chunk_boundaries_can_split_escapes_and_utf8() {
    let mut stream = JsonIndexer::new(limits());
    let escaped = br#"{"s":"\uD83D\uDE00"}"#;
    for byte in escaped {
        stream.feed(&[*byte]).unwrap();
    }
    let index = stream.finish().unwrap();
    assert_eq!(
        index.lookup(escaped, &[P::Key("s".into())]).unwrap().kind,
        TokenKind::String
    );

    let mut utf8 = JsonIndexer::new(limits());
    utf8.feed(b"\"\xf0\x9f").unwrap();
    utf8.feed(b"\x98\x80\"").unwrap();
    assert_eq!(utf8.finish().unwrap().tokens().len(), 1);
}

#[test]
fn malformed_and_truncated_strings_have_precise_categories() {
    for input in [&b"\"\\q\""[..], &b"\"\\uD800x\""[..]] {
        assert!(matches!(
            TokenIndex::parse(input, limits()).unwrap_err().kind,
            ErrorKind::InvalidEscape | ErrorKind::InvalidUnicode
        ));
    }
    for input in [
        &b"[1,"[..],
        &b"\"open"[..],
        &b"{\"a\":"[..],
        &b"\"\\u12"[..],
    ] {
        assert_eq!(
            TokenIndex::parse(input, limits()).unwrap_err().kind,
            ErrorKind::UnexpectedEnd
        );
    }
    assert_eq!(
        TokenIndex::parse(b"[1,]", limits()).unwrap_err().kind,
        ErrorKind::UnexpectedByte
    );
    let error = TokenIndex::parse(b"\"a\xf0\x9f\"", limits()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidUtf8);
    assert_eq!(error.offset, 2);
}

#[test]
fn every_configured_bound_is_enforced() {
    let mut l = limits();
    l.max_input_bytes = 2;
    assert_eq!(
        TokenIndex::parse(b"null", l).unwrap_err().kind,
        ErrorKind::InputLimit
    );
    let mut l = limits();
    l.max_tokens = 1;
    assert_eq!(
        TokenIndex::parse(b"[0]", l).unwrap_err().kind,
        ErrorKind::TokenLimit
    );
    let mut l = limits();
    l.max_depth = 0;
    assert_eq!(
        TokenIndex::parse(b"[[0]]", l).unwrap_err().kind,
        ErrorKind::DepthLimit
    );
    let mut l = limits();
    l.max_string_bytes = 2;
    assert_eq!(
        TokenIndex::parse(br#""abc""#, l).unwrap_err().kind,
        ErrorKind::StringLimit
    );

    let mut stream_limits = limits();
    stream_limits.max_input_bytes = 2;
    let mut stream = JsonIndexer::new(stream_limits);
    stream.feed(b"12").unwrap();
    assert_eq!(stream.feed(b"3").unwrap_err().kind, ErrorKind::InputLimit);
}

#[test]
fn duplicate_keys_resolve_to_first_member_and_trailing_data_is_rejected() {
    let source = br#"{"x":1,"x":2}"#;
    let index = parse(source);
    let token = index.lookup(source, &[P::Key("x".into())]).unwrap();
    assert_eq!(&source[token.start..token.end], b"1");
    assert_eq!(
        TokenIndex::parse(b"null false", limits()).unwrap_err().kind,
        ErrorKind::TrailingData
    );
}
