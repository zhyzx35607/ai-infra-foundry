use protobuf_compat::{compare, load_descriptor_set, Policy};

// Small wire-accurate FileDescriptorSet fixtures; no protoc runtime is needed.
fn v(mut n: u64) -> Vec<u8> {
    let mut b = Vec::new();
    while n >= 128 {
        b.push((n as u8) | 128);
        n >>= 7;
    }
    b.push(n as u8);
    b
}
fn fld(n: u32, b: &[u8]) -> Vec<u8> {
    let mut x = v(((n as u64) << 3) | 2);
    x.extend(v(b.len() as u64));
    x.extend(b);
    x
}
fn vi(n: u32, x: u64) -> Vec<u8> {
    let mut b = v((n as u64) << 3);
    b.extend(v(x));
    b
}
fn msg(parts: Vec<Vec<u8>>) -> Vec<u8> {
    parts.into_iter().flatten().collect()
}
fn fixture(type_id: u64, number: u64, extra: bool) -> Vec<u8> {
    let field = vec![fld(1, b"id"), vi(3, number), vi(4, 1), vi(5, type_id)];
    let mut m = vec![fld(1, b"Record"), fld(2, &msg(field))];
    if extra {
        m.push(fld(
            2,
            &msg(vec![fld(1, b"note"), vi(3, 2), vi(4, 1), vi(5, 9)]),
        ));
    }
    let file = msg(vec![
        fld(1, b"test.proto"),
        fld(2, b"acme"),
        fld(4, &msg(m)),
    ]);
    fld(1, &file)
}
#[test]
fn loads_and_compares_descriptor_wire_changes_and_additions() {
    let old = load_descriptor_set(&fixture(5, 1, false)).unwrap();
    let compatible = load_descriptor_set(&fixture(5, 1, true)).unwrap();
    assert!(compare(&old, &compatible, Policy::Wire).compatible);
    let breaking = load_descriptor_set(&fixture(9, 1, false)).unwrap();
    let report = compare(&old, &breaking, Policy::Wire);
    assert!(!report.compatible);
    assert_eq!(report.diagnostics[0].code, "FIELD_WIRE_TYPE_CHANGED");
    assert_eq!(report.diagnostics[0].path, "acme.Record.id");
}

#[test]
fn json_report_is_stable_and_cli_status_tracks_breaks() {
    use std::process::Command;
    let root = env!("CARGO_MANIFEST_DIR");
    let baseline = std::env::temp_dir().join("protobuf-compat-baseline.pb");
    let candidate = std::env::temp_dir().join("protobuf-compat-candidate.pb");
    std::fs::write(&baseline, fixture(5, 1, false)).unwrap();
    std::fs::write(&candidate, fixture(9, 1, false)).unwrap();
    let bin = env!("CARGO_BIN_EXE_protobuf-compat");
    let run = || {
        Command::new(bin)
            .arg(&baseline)
            .arg(&candidate)
            .args(["--format", "json"])
            .output()
            .unwrap()
    };
    let first = run();
    let second = run();
    assert_eq!(first.status.code(), Some(1));
    assert_eq!(first.stdout, second.stdout);
    assert!(String::from_utf8_lossy(&first.stdout).contains("FIELD_WIRE_TYPE_CHANGED"));
    let _ = root;
    std::fs::remove_file(baseline).unwrap();
    std::fs::remove_file(candidate).unwrap();
}
