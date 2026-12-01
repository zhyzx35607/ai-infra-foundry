use gguf_inspector::inspect;
use std::io::Cursor;
fn u32w(v: &mut Vec<u8>, x: u32) {
    v.extend(x.to_le_bytes())
}
fn u64w(v: &mut Vec<u8>, x: u64) {
    v.extend(x.to_le_bytes())
}
fn s(v: &mut Vec<u8>, x: &str) {
    u64w(v, x.len() as u64);
    v.extend(x.as_bytes())
}
fn fixture(offset: u64) -> Vec<u8> {
    let mut v = b"GGUF".to_vec();
    u32w(&mut v, 3);
    u64w(&mut v, 1);
    u64w(&mut v, 1);
    s(&mut v, "meta");
    u32w(&mut v, 7);
    v.push(1);
    s(&mut v, "x");
    u32w(&mut v, 1);
    u64w(&mut v, 64);
    u32w(&mut v, 2);
    u64w(&mut v, offset);
    let n = (32 - v.len() % 32) % 32;
    v.resize(v.len() + n, 0);
    v.resize(v.len() + 128, 0);
    v
}
#[test]
fn parses_tensor_layout_and_metadata() {
    let r = inspect(Cursor::new(fixture(0))).unwrap();
    assert_eq!(r.tensors[0].storage_bytes, 36);
    assert_eq!(r.total_storage_bytes, 36);
    assert_eq!(r.metadata[0].value, true);
}
#[test]
fn rejects_bad_range_and_truncated_metadata() {
    assert!(inspect(Cursor::new(fixture(128)))
        .unwrap_err()
        .to_string()
        .contains("exceeds file size"));
    let mut v = fixture(0);
    v.truncate(19);
    assert!(inspect(Cursor::new(v))
        .unwrap_err()
        .to_string()
        .contains("truncated file"));
}
