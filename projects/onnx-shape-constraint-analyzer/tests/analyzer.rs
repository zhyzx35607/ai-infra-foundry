use onnx_shape_constraint_analyzer::{analyze, Dim};
fn varint(out: &mut Vec<u8>, mut value: usize) {
    while value >= 0x80 {
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}
fn field(out: &mut Vec<u8>, number: u8, value: &[u8]) {
    varint(out, ((number as usize) << 3) | 2);
    varint(out, value.len());
    out.extend(value);
}
fn varint_field(out: &mut Vec<u8>, number: u8, value: u8) {
    varint(out, (number as usize) << 3);
    varint(out, value as usize);
}
fn vi(name: &str, dims: &[Option<i64>]) -> Vec<u8> {
    let mut shape = vec![];
    for d in dims {
        let mut x = vec![];
        if let Some(d) = d {
            varint_field(&mut x, 1, *d as u8)
        } else {
            field(&mut x, 2, b"x")
        }
        field(&mut shape, 2, &x)
    }
    let mut sh = Vec::new();
    field(&mut sh, 2, &shape);
    let mut ty = Vec::new();
    field(&mut ty, 2, &sh);
    let mut tensor_type = Vec::new();
    field(&mut tensor_type, 1, &ty);
    let mut value = Vec::new();
    field(&mut value, 1, name.as_bytes());
    field(&mut value, 2, &tensor_type);
    value
}
fn model(inputs: Vec<Vec<u8>>, nodes: Vec<Vec<u8>>) -> Vec<u8> {
    let mut graph = Vec::new();
    for n in nodes {
        field(&mut graph, 1, &n)
    }
    for i in inputs {
        field(&mut graph, 11, &i)
    }
    let mut m = Vec::new();
    field(&mut m, 7, &graph);
    m
}
fn node(op: &str, inputs: &[&str], output: &str) -> Vec<u8> {
    let mut n = Vec::new();
    for i in inputs {
        field(&mut n, 1, i.as_bytes())
    }
    field(&mut n, 2, output.as_bytes());
    field(&mut n, 4, op.as_bytes());
    n
}
#[test]
fn valid_identity_and_broadcast_propagate() {
    let b = model(
        vec![vi("a", &[Some(2), Some(3)]), vi("b", &[Some(1), Some(3)])],
        vec![node("Identity", &["a"], "c"), node("Add", &["c", "b"], "d")],
    );
    let r = analyze(&b, 1024).unwrap();
    assert_eq!(r.tensors["d"], vec![Dim::Known(2), Dim::Known(3)]);
    assert!(r.diagnostics.is_empty());
}
#[test]
fn contradiction_and_dynamic_are_reported() {
    let b = model(
        vec![vi("a", &[Some(2), Some(3)]), vi("b", &[Some(4), Some(5)])],
        vec![node("Add", &["a", "b"], "c")],
    );
    let r = analyze(&b, 1024).unwrap();
    assert!(r.diagnostics.iter().any(|d| d.code == "broadcast_mismatch"));
    assert!(r.tensors.contains_key("c"));
    let dynm = model(
        vec![vi("x", &[None, Some(3)])],
        vec![node("Identity", &["x"], "y")],
    );
    let r = analyze(&dynm, 1024).unwrap();
    assert!(r.diagnostics.iter().any(|d| d.code == "unknown_dimension"));
    assert_eq!(
        r.tensors["y"],
        vec![Dim::Unknown("x".into()), Dim::Known(3)]
    );
}

#[test]
fn unsupported_operator_is_identified_and_does_not_invent_a_shape() {
    let b = model(
        vec![vi("x", &[Some(2), Some(3)])],
        vec![node("NonZero", &["x"], "indices")],
    );
    let r = analyze(&b, 1024).unwrap();
    let diagnostic = r
        .diagnostics
        .iter()
        .find(|d| d.code == "unsupported_operator")
        .unwrap();
    assert_eq!(diagnostic.node.as_deref(), Some("NonZero"));
    assert_eq!(diagnostic.tensor.as_deref(), Some("indices"));
    assert!(!r.tensors.contains_key("indices"));
}

#[test]
fn transpose_propagates_reordered_dimensions() {
    let b = model(
        vec![vi("x", &[Some(2), Some(3), Some(5)])],
        vec![node("Transpose", &["x"], "y")],
    );
    let r = analyze(&b, 1024).unwrap();
    assert_eq!(
        r.tensors["y"],
        vec![Dim::Known(5), Dim::Known(3), Dim::Known(2)]
    );
}
#[test]
fn parser_obeys_byte_limit() {
    assert!(analyze(&[58, 0], 1).is_err());
}
