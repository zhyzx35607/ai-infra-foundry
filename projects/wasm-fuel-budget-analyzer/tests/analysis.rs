use std::collections::BTreeMap;
use wasm_fuel_budget_analyzer::{analyze, Policy};

fn module(code: &[u8]) -> Vec<u8> {
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    m.extend([1, 4, 1, 0x60, 0, 0]); // one () -> () function type
    m.extend([3, 2, 1, 0]); // one function of type zero
    let body = [0]
        .into_iter()
        .chain(code.iter().copied())
        .collect::<Vec<_>>();
    m.extend([10, (body.len() + 2) as u8, 1, body.len() as u8]);
    m.extend(body);
    m
}

#[test]
fn per_instruction_costs_and_loop_bounds_drive_fuel_estimate() {
    let bytes = module(&[0x03, 0x40, 0x01, 0x0b, 0x0b]);
    let mut p = Policy {
        instruction_costs: BTreeMap::from([
            ("loop".into(), 2),
            ("nop".into(), 3),
            ("end".into(), 1),
        ]),
        ..Policy::default()
    };
    p.loop_bounds.insert("0:0".into(), 4);
    let d = analyze(&bytes, &p).unwrap();
    assert_eq!(d.fuel_estimate, 16);
    assert!(d.uncertainty_diagnostics.is_empty());
}

#[test]
fn loop_end_closes_nested_control_constructs_and_excludes_delimiters_from_repeats() {
    let bytes = module(&[0x03, 0x40, 0x02, 0x40, 0x01, 0x0b, 0x0b, 0x0b]);
    let mut policy = Policy {
        instruction_costs: BTreeMap::from([
            ("loop".into(), 2),
            ("block".into(), 7),
            ("nop".into(), 3),
            ("end".into(), 5),
        ]),
        ..Policy::default()
    };
    policy.loop_bounds.insert("0:0".into(), 4);
    let decision = analyze(&bytes, &policy).unwrap();
    assert_eq!(decision.functions[0].instruction_count, 6);
    assert_eq!(decision.fuel_estimate, 72);
}

#[test]
fn reports_uncertainty_and_limit_comparisons() {
    let d = analyze(&module(&[0x40, 0, 0x0b]), &Policy::default()).unwrap();
    assert_eq!(d.memory_growth_pages_estimate, 256);
    assert!(d
        .uncertainty_diagnostics
        .iter()
        .any(|x| x.contains("memory.grow")));
    assert_eq!(d.limit_comparisons["memory_pages"].estimate, 256);
    let json = serde_json::to_value(d).unwrap();
    assert!(json["assumptions"].is_array());
    assert!(json["limit_comparisons"]["fuel"]["within_limit"]
        .as_bool()
        .unwrap());
}

#[test]
fn rejects_bad_magic() {
    assert!(analyze(b"nope", &Policy::default()).is_err());
}

#[test]
fn charges_imported_functions_using_configured_resource_estimates() {
    let mut bytes = b"\0asm\x01\0\0\0".to_vec();
    bytes.extend([1, 4, 1, 0x60, 0, 0]);
    bytes.extend([2, 11, 1, 3, b'e', b'n', b'v', 3, b'l', b'o', b'g', 0, 0]);
    bytes.extend([3, 2, 1, 0]);
    let body = [0, 0x10, 0, 0x0b];
    bytes.extend([10, 6, 1, 4]);
    bytes.extend(body);
    let mut policy = Policy::default();
    policy.allowed_imports.push("env.log".into());
    policy.import_fuel.insert("env.log".into(), 40);
    let decision = analyze(&bytes, &policy).unwrap();
    assert_eq!(decision.fuel_estimate, 42);
    assert!(decision.admitted);
}
