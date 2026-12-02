use onnx_graph_inspector::{inspect, Limits};
use std::io::Cursor;

fn vi(mut n: u64, out: &mut Vec<u8>) {
    while n >= 128 {
        out.push((n as u8) | 128);
        n >>= 7;
    }
    out.push(n as u8);
}
fn field(n: u8, b: &[u8], out: &mut Vec<u8>) {
    vi(((n as u64) << 3) | 2, out);
    vi(b.len() as u64, out);
    out.extend_from_slice(b);
}
fn strfield(n: u8, s: &str, out: &mut Vec<u8>) {
    field(n, s.as_bytes(), out);
}
fn fixture() -> Vec<u8> {
    let mut node = Vec::new();
    strfield(1, "x", &mut node);
    strfield(2, "y", &mut node);
    strfield(3, "relu0", &mut node);
    strfield(4, "Relu", &mut node);
    let mut dim = Vec::new();
    vi(8, &mut dim);
    vi(4, &mut dim);
    let mut dimension = Vec::new();
    vi(1 << 3, &mut dimension);
    vi(4, &mut dimension);
    let mut shape = Vec::new();
    field(1, &dimension, &mut shape);
    let mut tensor = Vec::new();
    vi((1 << 3) | 2, &mut tensor);
    vi(1, &mut tensor);
    vi(2 << 3, &mut tensor);
    field(2, &shape, &mut tensor);
    let mut tensor_type = Vec::new();
    field(1, &tensor, &mut tensor_type);
    let mut value = Vec::new();
    strfield(1, "x", &mut value);
    field(2, &tensor_type, &mut value);
    let mut graph = Vec::new();
    field(1, &node, &mut graph);
    field(11, &value, &mut graph);
    let mut model = Vec::new();
    field(7, &graph, &mut model);
    model
}
#[test]
fn extracts_topology_and_emits_stable_json() {
    let bytes = fixture();
    let first = inspect(Cursor::new(bytes.clone()), &Limits::default()).unwrap();
    let second = inspect(Cursor::new(bytes), &Limits::default()).unwrap();
    assert_eq!(first.nodes[0].op_type, "Relu");
    assert_eq!(first.nodes[0].inputs, vec!["x"]);
    assert_eq!(first.nodes[0].outputs, vec!["y"]);
    assert_eq!(first.values[0].dimensions, Some(vec![Some(4)]));
    assert_eq!(
        serde_json::to_string(&first).unwrap(),
        serde_json::to_string(&second).unwrap()
    );
}
#[test]
fn rejects_bad_wire_and_enforces_limits() {
    assert!(inspect(Cursor::new(vec![0]), &Limits::default()).is_err());
    let bytes = fixture();
    let l = Limits {
        max_bytes: bytes.len() as u64 - 1,
        ..Limits::default()
    };
    assert!(inspect(Cursor::new(bytes.clone()), &l).is_err());
    let l = Limits {
        max_fields: 1,
        ..Limits::default()
    };
    assert!(inspect(Cursor::new(bytes), &l).is_err());
}
