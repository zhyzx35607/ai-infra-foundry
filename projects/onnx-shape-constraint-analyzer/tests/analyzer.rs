use onnx_shape_constraint_analyzer::{analyze, Dim};
fn field(out: &mut Vec<u8>, key: u8, value: &[u8]) {
    out.push(key);
    out.push(value.len() as u8);
    out.extend(value);
}
fn vi(name: &str, dims: &[Option<i64>]) -> Vec<u8> {
    let mut shape = vec![];
    for d in dims {
        let mut x = vec![];
        if let Some(d) = d {
            x.extend([8, (*d as u8)])
        } else {
            x.extend([18, 1, b'x'])
        }
        shape.extend([10, x.len() as u8]);
        shape.extend(x)
    }
    let mut sh = Vec::new();
    field(&mut sh, 10, &shape);
    let mut ty = Vec::new();
    field(&mut ty, 18, &sh);
    let mut value = Vec::new();
    field(&mut value, 10, name.as_bytes());
    field(&mut value, 18, &ty);
    value
}
fn model(inputs: Vec<Vec<u8>>, nodes: Vec<Vec<u8>>) -> Vec<u8> {
    let mut graph = Vec::new();
    for n in nodes {
        field(&mut graph, 10, &n)
    }
    for i in inputs {
        field(&mut graph, 90, &i)
    }
    let mut m = Vec::new();
    field(&mut m, 58, &graph);
    m
}
fn node(op: &str, inputs: &[&str], output: &str) -> Vec<u8> {
    let mut n = Vec::new();
    for i in inputs {
        field(&mut n, 10, i.as_bytes())
    }
    field(&mut n, 18, output.as_bytes());
    field(&mut n, 34, op.as_bytes());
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
}
#[test]
fn parser_obeys_byte_limit() {
    assert!(analyze(&[58, 0], 1).is_err());
}
