use cbor_inspector::{inspect, Error, Limits};
fn run(bytes: &[u8]) -> Result<cbor_inspector::Inspection, Error> {
    inspect(bytes, Limits::default())
}
#[test]
fn truncated_and_limits_are_bounded() {
    assert!(matches!(run(&[0x1a, 0, 0]), Err(Error::Truncated { .. })));
    let mut l = Limits::default();
    l.max_depth = 1;
    assert!(matches!(
        inspect([0x81, 0x81, 0x00].as_slice(), l),
        Err(Error::Limit {
            kind: "nesting depth",
            ..
        })
    ));
}
#[test]
fn audits_preferred_arguments_and_duplicate_keys() {
    let noncanonical = run(&[0x18, 0x01]).unwrap();
    assert_eq!(noncanonical.diagnostics[0].kind, "non_preferred_integer");
    let duplicate = run(&[0xa2, 0x01, 0x00, 0x01, 0x01]).unwrap();
    assert!(duplicate
        .diagnostics
        .iter()
        .any(|d| d.kind == "duplicate_map_key"));
}
#[test]
fn detects_map_order_and_float_width() {
    let unordered = run(&[0xa2, 0x02, 0x00, 0x01, 0x00]).unwrap();
    assert!(unordered
        .diagnostics
        .iter()
        .any(|d| d.kind == "map_key_order"));
    let wide = run(&[0xfa, 0x3f, 0x80, 0x00, 0x00]).unwrap();
    assert!(wide
        .diagnostics
        .iter()
        .any(|d| d.kind == "non_preferred_float"));
}
