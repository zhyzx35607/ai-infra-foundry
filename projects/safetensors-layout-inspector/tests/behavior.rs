use safetensors_layout_inspector::{inspect_reader, Limits};
use std::io::{Cursor, Read, Seek, SeekFrom};
fn make(header: &str, payload: &[u8]) -> Vec<u8> {
    let mut b = (header.len() as u64).to_le_bytes().to_vec();
    b.extend_from_slice(header.as_bytes());
    b.extend_from_slice(payload);
    b
}
#[test]
fn valid_and_diagnostics() {
    let b = make(
        r#"{"x":{"dtype":"F32","shape":[1],"data_offsets":[0,4]}}"#,
        &[0; 4],
    );
    assert!(
        inspect_reader(&mut Cursor::new(&b), b.len() as u64, Limits::default())
            .unwrap()
            .valid
    );
    let b = make(
        r#"{"a":{"dtype":"U8","shape":[4],"data_offsets":[0,4]},"b":{"dtype":"U8","shape":[4],"data_offsets":[2,6]}}"#,
        &[0; 6],
    );
    let r = inspect_reader(&mut Cursor::new(&b), b.len() as u64, Limits::default()).unwrap();
    assert!(!r.valid);
    assert!(r.diagnostics.iter().any(|d| d.contains("overlapping")));
    let b = make(
        r#"{"x":{"dtype":"F32","shape":[2],"data_offsets":[0,4]}}"#,
        &[0; 4],
    );
    assert!(
        !inspect_reader(&mut Cursor::new(&b), b.len() as u64, Limits::default())
            .unwrap()
            .valid
    );
    let b = make(
        r#"{"x":{"dtype":"MAGIC","shape":[2],"data_offsets":[0,2]}}"#,
        &[0; 2],
    );
    assert!(
        !inspect_reader(&mut Cursor::new(&b), b.len() as u64, Limits::default())
            .unwrap()
            .valid
    );
}
#[test]
fn bounded_and_truncated() {
    let b = [1u8, 0, 0, 0, 0, 0, 0, 0, b'{'];
    assert!(inspect_reader(&mut Cursor::new(&b), b.len() as u64, Limits::default()).is_err());
    let b = make("{}", &[]);
    let l = Limits {
        max_header_bytes: 1,
        ..Limits::default()
    };
    assert!(inspect_reader(&mut Cursor::new(&b), b.len() as u64, l).is_err());
}
#[test]
fn oversized_metadata_reported() {
    let b = make(
        r#"{"__metadata__":{"x":"long"},"x":{"dtype":"U8","shape":[0],"data_offsets":[0,0]}}"#,
        &[],
    );
    let l = Limits {
        max_metadata_bytes: 2,
        ..Limits::default()
    };
    assert!(
        !inspect_reader(&mut Cursor::new(&b), b.len() as u64, l)
            .unwrap()
            .valid
    );
}

#[test]
fn tensor_and_shape_limits_are_enforced() {
    let b = make(
        r#"{"a":{"dtype":"U8","shape":[1],"data_offsets":[0,1]},"b":{"dtype":"U8","shape":[1],"data_offsets":[1,2]}}"#,
        &[0; 2],
    );
    let limits = Limits {
        max_tensors: 1,
        ..Limits::default()
    };
    assert!(matches!(
        inspect_reader(&mut Cursor::new(&b), b.len() as u64, limits),
        Err(safetensors_layout_inspector::InspectError::TooManyTensors)
    ));

    let b = make(
        r#"{"x":{"dtype":"U8","shape":[1,-1],"data_offsets":[0,1]}}"#,
        &[0],
    );
    let report = inspect_reader(&mut Cursor::new(&b), b.len() as u64, Limits::default()).unwrap();
    assert!(!report.valid);
    assert!(report.tensors[0]
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.contains("invalid shape")));
}

struct Probe {
    inner: Cursor<Vec<u8>>,
    furthest: usize,
}
impl Read for Probe {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(b)?;
        self.furthest = self.furthest.max(self.inner.position() as usize);
        Ok(n)
    }
}
impl Seek for Probe {
    fn seek(&mut self, p: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(p)
    }
}
#[test]
fn no_payload_read_without_hash() {
    let b = make(
        r#"{"x":{"dtype":"U8","shape":[4],"data_offsets":[0,4]}}"#,
        &[7; 4],
    );
    let mut p = Probe {
        inner: Cursor::new(b.clone()),
        furthest: 0,
    };
    inspect_reader(&mut p, b.len() as u64, Limits::default()).unwrap();
    assert_eq!(p.furthest, b.len() - 4);
}
