use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

fn invoke(input: &Value) -> (bool, String, Value) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_event-schema-compat"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("CLI starts");
    writeln!(child.stdin.take().expect("stdin"), "{input}").expect("write input");
    let output = child.wait_with_output().expect("CLI exits");
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 output");
    let value = serde_json::from_str(stdout.trim()).expect("one JSON result");
    (output.status.success(), stdout, value)
}

fn comparison(writer: &str, reader: &str) -> Value {
    json!({"op":"compare", "writer":writer, "reader":reader})
}

#[test]
fn additive_defaulted_evolution_is_compatible_and_deterministic() {
    let v1 = include_str!("../fixtures/v1.json");
    let v2 = include_str!("../fixtures/v2.json");
    let (ok, first, report) = invoke(&comparison(v1, v2));
    let (again_ok, second, _) = invoke(&comparison(v1, v2));
    assert!(ok && again_ok, "safe additive evolution must pass the gate");
    assert_eq!(
        first, second,
        "diagnostics and plan ordering must be stable"
    );
    assert_eq!(report["compatible"], true);
    assert!(report.get("diagnostics").is_some());
    assert!(report.get("migration_plan").is_some());
}

#[test]
fn incompatible_primitive_change_fails_the_gate_with_diagnostics() {
    let v1 = include_str!("../fixtures/v1.json");
    let v3 = include_str!("../fixtures/v3-breaking.json");
    let (ok, _, report) = invoke(&comparison(v1, v3));
    assert!(!ok, "breaking changes must produce nonzero exit status");
    assert_eq!(report["compatible"], false);
    assert!(!report["diagnostics"]
        .as_array()
        .expect("diagnostic list")
        .is_empty());
}

#[test]
fn matrix_returns_stable_named_directional_entries() {
    let input = json!({
        "op":"matrix",
        "schemas":[
            {"name":"v1", "schema":include_str!("../fixtures/v1.json")},
            {"name":"v2", "schema":include_str!("../fixtures/v2.json")}
        ]
    });
    let (ok, first, result) = invoke(&input);
    let (again_ok, second, _) = invoke(&input);
    assert!(ok && again_ok);
    assert_eq!(first, second);
    let entries = result["results"].as_array().expect("matrix entries");
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0]["writer"], "v1");
    assert_eq!(entries[0]["reader"], "v1");
    assert_eq!(entries[1]["writer"], "v1");
    assert_eq!(entries[1]["reader"], "v2");
}
