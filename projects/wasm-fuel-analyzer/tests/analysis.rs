use wasm_fuel_analyzer::{analyze, to_json, Limits};
fn module(body: &[u8]) -> Vec<u8> {
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    let ty = [1, 4, 1, 0x60, 0, 0];
    m.extend(ty);
    m.extend([3, 2, 1, 0]);
    let mut p = vec![1, body.len() as u8];
    p.extend(body);
    m.push(10);
    m.push(p.len() as u8);
    m.extend(p);
    m
}
#[test]
fn straight_line_and_loop_bounds() {
    let a = analyze(&module(&[0, 0x41, 1, 0x1a, 0x0b]), &Limits::default()).unwrap();
    assert_eq!(a.functions[0].lower_fuel, Some(2));
    assert_eq!(a.functions[0].upper_fuel, Some(2));
    let b = analyze(&module(&[0, 3, 0x40, 0, 0x0b, 0x0b]), &Limits::default()).unwrap();
    assert_eq!(b.functions[0].upper_fuel, None);
    assert_eq!(b.diagnostics, b.functions[0].diagnostics);
    assert_eq!(to_json(&b), to_json(&b));
}
#[test]
fn if_else_uses_branch_envelope() {
    let report = analyze(
        &module(&[0, 0x04, 0x40, 0x41, 1, 0x05, 0x41, 2, 0x0b, 0x0b]),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(report.functions[0].lower_fuel, Some(2));
    assert_eq!(report.functions[0].upper_fuel, Some(2));
}
#[test]
fn rejects_truncated_sections() {
    assert!(analyze(b"\0asm\x01\0\0\0\x0a\x05", &Limits::default()).is_err());
}
#[test]
fn instruction_limit_returns_unknown_bounds() {
    let limits = Limits {
        max_instructions: 1,
        ..Limits::default()
    };
    let report = analyze(&module(&[0, 0x41, 1, 0x1a, 0x0b]), &limits).unwrap();
    assert_eq!(report.functions[0].upper_fuel, None);
    assert!(report.diagnostics[0].contains("instruction limit"));
}
