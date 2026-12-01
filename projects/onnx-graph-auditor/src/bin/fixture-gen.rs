use std::{env, fs, path::PathBuf};

fn varint(mut v: u64, out: &mut Vec<u8>) {
    while v >= 128 {
        out.push((v as u8) | 128);
        v >>= 7;
    }
    out.push(v as u8);
}
fn field(n: u32, wire: u8, data: &[u8], out: &mut Vec<u8>) {
    varint(((n as u64) << 3) | wire as u64, out);
    if wire == 2 {
        varint(data.len() as u64, out);
        out.extend_from_slice(data);
    } else {
        out.extend_from_slice(data);
    }
}
fn text(n: u32, value: &str, out: &mut Vec<u8>) {
    field(n, 2, value.as_bytes(), out);
}
fn model(nodes: usize, bad: bool) -> Vec<u8> {
    let mut graph = Vec::new();
    let mut first_input = Vec::new();
    text(1, "x", &mut first_input);
    field(11, 2, &first_input, &mut graph);
    for i in 0..nodes {
        let mut node = Vec::new();
        let input = if i == 0 {
            "x".to_owned()
        } else {
            format!("v{}", i - 1)
        };
        text(1, &input, &mut node);
        text(2, &format!("v{i}"), &mut node);
        text(3, &format!("node{i}"), &mut node);
        text(4, "Identity", &mut node);
        field(1, 2, &node, &mut graph);
    }
    if bad {
        let mut init = Vec::new();
        let mut dim = Vec::new();
        varint(8, &mut dim);
        varint(u64::MAX, &mut dim);
        field(1, 2, &dim, &mut init);
        varint(16, &mut init);
        varint(1, &mut init);
        text(8, "unused", &mut init);
        field(5, 2, &init, &mut graph);
    }
    let mut gname = Vec::new();
    text(2, "generated", &mut gname);
    graph.extend_from_slice(&gname);
    let mut model = Vec::new();
    field(7, 2, &graph, &mut model);
    field(8, 2, &[16, 13], &mut model); // default-domain opset 13
    model
}
fn main() {
    let out = env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("fixtures"));
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("valid.onnx"), model(1000, false)).unwrap();
    fs::write(out.join("large.onnx"), model(100_000, false)).unwrap();
    fs::write(out.join("malformed.onnx"), [0xff, 0xff, 0xff]).unwrap();
    fs::write(out.join("adversarial-metadata.onnx"), model(12, true)).unwrap();
    println!("wrote fixtures to {}", out.display());
}
