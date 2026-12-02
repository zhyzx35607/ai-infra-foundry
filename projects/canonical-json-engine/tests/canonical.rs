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
fn normalizes_numeric_forms() {
    assert_eq!(canon("1.0"), "1");
    assert_eq!(canon("1e2"), "100");
    assert_eq!(canon("-0"), "0");
    assert_eq!(canon("0.00100"), "0.001");
    assert!(matches!(
        canonicalize(b"1e999", Limits::default()),
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(
        canonicalize(b"01", Limits::default()),
        Err(Error::Invalid(_))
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
}
