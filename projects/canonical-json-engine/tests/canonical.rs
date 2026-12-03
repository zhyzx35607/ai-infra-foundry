use canonical_json_engine::{canonicalize, Error, Limits};
fn canon(s: &str) -> String {
    String::from_utf8(canonicalize(s.as_bytes(), Limits::default()).unwrap().bytes).unwrap()
}
#[test]
fn sorts_keys_and_hashes_repeatably() {
    let a = canonicalize(br#"{"z":1,"a":true}"#, Limits::default()).unwrap();
    let b = canonicalize(br#"{"a":true,"z":1}"#, Limits::default()).unwrap();
    assert_eq!(a.bytes, b.bytes);
    assert_eq!(a.sha256, b.sha256);
    assert_eq!(String::from_utf8(a.bytes).unwrap(), r#"{"a":true,"z":1}"#);
}

#[test]
fn emits_explicit_string_escaping_profile() {
    assert_eq!(canon(r#""é/\n\u0001""#), "\"é/\\n\\u0001\"");
}

#[test]
fn normalizes_numeric_forms() {
    assert_eq!(canon("1.0"), "1");
    assert_eq!(canon("1e2"), "100");
    assert_eq!(canon("-0"), "0");
    assert_eq!(canon("0.00100"), "0.001");
    assert_eq!(canon("1.0000000000000001"), "1.0000000000000001");
    assert_eq!(canon("12300e-4"), "1.23");
    assert_eq!(canon("-0.000e+100"), "0");
    assert_eq!(canon("1e308"), format!("1{}", "0".repeat(308)));
    assert_eq!(canon("1e-308"), format!("0.{}1", "0".repeat(307)));
    assert!(matches!(
        canonicalize(b"1e999", Limits::default()),
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(
        canonicalize(b"01", Limits::default()),
        Err(Error::Invalid(_))
    ));
    for invalid in [b"+1".as_slice(), b".1"] {
        assert!(matches!(
            canonicalize(invalid, Limits::default()),
            Err(Error::Invalid(d)) if d.kind == "invalid_number"
        ));
    }
}

#[test]
fn enforces_json_grammar_and_resource_limits() {
    assert_eq!(canon(" \t\r\n[1] "), "[1]");
    for invalid in [b"\x0bnull".as_slice(), b"\x0cnull"] {
        assert!(matches!(
            canonicalize(invalid, Limits::default()),
            Err(Error::Invalid(_))
        ));
    }

    let byte_limited = Limits {
        max_bytes: 2,
        ..Limits::default()
    };
    assert_eq!(canonicalize(b"[]", byte_limited).unwrap().bytes, b"[]");
    assert!(matches!(
        canonicalize(b"null", byte_limited),
        Err(Error::Limit(d)) if d.kind == "byte_limit"
    ));

    let collection_limited = Limits {
        max_collection_len: 1,
        ..Limits::default()
    };
    assert!(matches!(
        canonicalize(b"[1,2]", collection_limited),
        Err(Error::Limit(d)) if d.kind == "collection_limit"
    ));

    let item_limited = Limits {
        max_items: 1,
        ..Limits::default()
    };
    assert!(matches!(
        canonicalize(b"[1]", item_limited),
        Err(Error::Limit(d)) if d.kind == "item_limit"
    ));

    let deeply_nested = format!("{}0{}", "[".repeat(258), "]".repeat(258));
    let high_depth_limit = Limits {
        max_depth: usize::MAX,
        ..Limits::default()
    };
    assert!(matches!(
        canonicalize(deeply_nested.as_bytes(), high_depth_limit),
        Err(Error::Limit(d)) if d.kind == "depth_limit"
    ));
}

#[test]
fn rejects_duplicates_and_enforces_depth() {
    assert!(
        matches!(canonicalize(br#"{"x":1,"x":2}"#, Limits::default()), Err(Error::Invalid(d)) if d.kind == "duplicate_key")
    );
    let limits = Limits {
        max_depth: 1,
        ..Limits::default()
    };
    assert!(
        matches!(canonicalize(b"[[0]]", limits), Err(Error::Limit(d)) if d.kind == "depth_limit")
    );
    assert!(matches!(
        canonicalize(br#"{"x":1,"\u0078":2}"#, Limits::default()),
        Err(Error::Invalid(d)) if d.kind == "duplicate_key"
    ));
}
