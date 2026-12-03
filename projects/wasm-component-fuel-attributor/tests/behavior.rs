use wasm_component_fuel_attributor::{analyze, CostModel, Limits};

fn leb(mut value: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        bytes.push(byte);
        if value == 0 {
            return bytes;
        }
    }
}

fn section(id: u8, payload: &[u8], module: &mut Vec<u8>) {
    module.push(id);
    module.extend(leb(payload.len()));
    module.extend(payload);
}

fn export(name: &str, function: u32, payload: &mut Vec<u8>) {
    payload.extend(leb(name.len()));
    payload.extend(name.as_bytes());
    payload.push(0);
    payload.extend(leb(function as usize));
}

fn module(
    imported_host: bool,
    with_table: bool,
    bodies: &[Vec<u8>],
    exports: &[(&str, u32)],
) -> Vec<u8> {
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    section(1, &[1, 0x60, 0, 0], &mut module);

    if imported_host {
        let imports = [1, 3, b'e', b'n', b'v', 4, b'h', b'o', b's', b't', 0, 0];
        section(2, &imports, &mut module);
    }
    if !bodies.is_empty() {
        let mut functions = vec![bodies.len() as u8];
        functions.extend(std::iter::repeat_n(0, bodies.len()));
        section(3, &functions, &mut module);
    }
    if with_table {
        section(4, &[1, 0x70, 0, 1], &mut module);
    }
    if !exports.is_empty() {
        let mut export_section = vec![exports.len() as u8];
        for (name, function) in exports {
            export(name, *function, &mut export_section);
        }
        section(7, &export_section, &mut module);
    }
    if !bodies.is_empty() {
        let mut code = vec![bodies.len() as u8];
        for body in bodies {
            code.extend(leb(body.len()));
            code.extend(body);
        }
        section(10, &code, &mut module);
    }
    module
}

fn one_function_module(body: &[u8], additional_sections: &[(u8, &[u8])]) -> Vec<u8> {
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    section(1, &[1, 0x60, 0, 0], &mut module);
    section(3, &[1, 0], &mut module);
    for (id, payload) in additional_sections {
        section(*id, payload, &mut module);
    }
    let mut code = vec![1];
    code.extend(leb(body.len()));
    code.extend(body);
    section(10, &code, &mut module);
    module
}

#[test]
fn shared_helper_and_host_costs_are_attributed_per_export_deterministically() {
    let module = module(
        true,
        false,
        &[
            vec![0, 0x10, 3, 0x0b],
            vec![0, 0x41, 1, 0x10, 3, 0x0b],
            vec![0, 0x10, 0, 0x0b],
        ],
        &[("zeta", 1), ("alpha", 2)],
    );
    let mut model = CostModel::default();
    model.host_calls.insert("env.host".into(), 50);

    let report = analyze(&module, &model, &Limits::default()).unwrap();
    assert_eq!(report.exports[0].name, "alpha");
    assert_eq!(report.exports[0].fuel, Some(59));
    assert_eq!(report.exports[1].name, "zeta");
    assert_eq!(report.exports[1].fuel, Some(58));
    assert_eq!(
        report.exports[1].dominant_path,
        vec!["func[1]", "func[3]", "env.host"]
    );
    assert_eq!(report.functions[3].reachable_exports, vec!["alpha", "zeta"]);

    let encoded = serde_json::to_vec(&report).unwrap();
    let repeated = analyze(&module, &model, &Limits::default()).unwrap();
    assert_eq!(encoded, serde_json::to_vec(&repeated).unwrap());
}

#[test]
fn dominant_path_uses_cost_instead_of_call_chain_length() {
    let module = module(
        false,
        false,
        &[
            vec![0, 0x10, 1, 0x10, 3, 0x0b],
            vec![0, 0x10, 2, 0x0b],
            vec![0, 0x41, 1, 0x0b],
            vec![0, 0x45, 0x0b],
        ],
        &[("run", 0)],
    );
    let model = CostModel {
        numeric: 100,
        ..CostModel::default()
    };
    let report = analyze(&module, &model, &Limits::default()).unwrap();

    assert_eq!(report.exports[0].fuel, Some(114));
    assert_eq!(report.exports[0].dominant_path, vec!["func[0]", "func[3]"]);
}

#[test]
fn recursion_and_indirect_calls_make_the_export_estimate_unknown() {
    let recursive = module(false, false, &[vec![0, 0x10, 0, 0x0b]], &[("loop", 0)]);
    let report = analyze(&recursive, &CostModel::default(), &Limits::default()).unwrap();
    assert_eq!(report.exports[0].fuel, None);
    assert!(report.exports[0]
        .diagnostics
        .iter()
        .any(|entry| entry.code == "recursion"));

    let indirect = module(
        false,
        true,
        &[vec![0, 0x11, 0, 0, 0x11, 0, 0, 0x0b]],
        &[("dynamic", 0)],
    );
    let report = analyze(&indirect, &CostModel::default(), &Limits::default()).unwrap();
    assert_eq!(report.exports[0].fuel, None);
    assert!(report.exports[0]
        .diagnostics
        .iter()
        .any(|entry| entry.code == "indirect_call"));
    assert_eq!(report.functions[0].diagnostics.len(), 1);
}

#[test]
fn malformed_bodies_and_function_count_mismatches_are_rejected() {
    let truncated_call = module(false, false, &[vec![0, 0x10]], &[("bad", 0)]);
    assert!(
        analyze(&truncated_call, &CostModel::default(), &Limits::default())
            .unwrap_err()
            .contains("malformed/unsupported function")
    );

    let missing_end = module(false, false, &[vec![0, 0x01]], &[("bad", 0)]);
    assert!(
        analyze(&missing_end, &CostModel::default(), &Limits::default())
            .unwrap_err()
            .contains("missing end opcode")
    );

    let invalid_reference_type = one_function_module(&[0, 0xd0, 0x7f, 0x0b], &[]);
    assert!(analyze(
        &invalid_reference_type,
        &CostModel::default(),
        &Limits::default()
    )
    .unwrap_err()
    .contains("expected a reference type"));

    let mut count_mismatch = b"\0asm\x01\0\0\0".to_vec();
    section(1, &[1, 0x60, 0, 0], &mut count_mismatch);
    section(3, &[1, 0], &mut count_mismatch);
    assert!(
        analyze(&count_mismatch, &CostModel::default(), &Limits::default())
            .unwrap_err()
            .contains("counts differ")
    );
}

#[test]
fn bulk_memory_and_table_indices_are_checked() {
    let exports = [1, 3, b'r', b'u', b'n', 0, 0];
    let bad_data_index = one_function_module(
        &[0, 0xfc, 8, 0, 0, 0x0b],
        &[(5, &[1, 0, 1]), (7, &exports), (12, &[0])],
    );
    assert!(
        analyze(&bad_data_index, &CostModel::default(), &Limits::default())
            .unwrap_err()
            .contains("memory.init data index 0 out of range")
    );

    let bad_element_index = one_function_module(
        &[0, 0xfc, 12, 0, 0, 0x0b],
        &[(4, &[1, 0x70, 0, 1]), (7, &exports), (9, &[0])],
    );
    assert!(analyze(
        &bad_element_index,
        &CostModel::default(),
        &Limits::default()
    )
    .unwrap_err()
    .contains("table.init element index 0 out of range"));
}

#[test]
fn configured_limits_accept_the_boundary_and_reject_work_past_it() {
    let basic_module = module(false, false, &[vec![0, 0x01, 0x0b]], &[("run", 0)]);
    let limits = Limits {
        max_instructions: 2,
        ..Limits::default()
    };
    assert!(analyze(&basic_module, &CostModel::default(), &limits).is_ok());
    let short_limits = Limits {
        max_instructions: 1,
        ..Limits::default()
    };
    assert!(analyze(&basic_module, &CostModel::default(), &short_limits)
        .unwrap_err()
        .contains("instruction analysis limit"));

    let graph_limits = Limits {
        max_graph_steps: 0,
        ..Limits::default()
    };
    assert!(analyze(&basic_module, &CostModel::default(), &graph_limits)
        .unwrap_err()
        .contains("call graph analysis limit"));

    let mut long_body = vec![0];
    long_body.extend(std::iter::repeat_n(0x01, 128));
    long_body.push(0x0b);
    let long_module = module(false, false, &[long_body], &[("long", 0)]);
    assert!(analyze(&long_module, &CostModel::default(), &Limits::default()).is_ok());
}

#[test]
fn component_binaries_receive_an_explicit_unsupported_diagnostic() {
    let component_header = b"\0asm\x0d\0\x01\0";
    assert!(
        analyze(component_header, &CostModel::default(), &Limits::default())
            .unwrap_err()
            .contains("component binaries are not decoded")
    );
}
