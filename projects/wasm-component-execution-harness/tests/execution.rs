use std::fs;
use wasm_component_execution_harness::{execute, ConfigFile, HarnessError, Limits, OutcomeKind};

fn component() -> Vec<u8> {
    wat::parse_str(
        r#"(component
          (core module $m
            (memory (export "memory") 1)
            (data (i32.const 0) "{}")
            (func (export "realloc") (param i32 i32 i32 i32) (result i32) (i32.const 8))
            (func (export "run") (param i32 i32) (result i32)
              (i32.const 16) (i32.const 0) (i32.store)
              (i32.const 16) (i32.const 2) (i32.store offset=4)
              (i32.const 16)))
          (core instance $i (instantiate $m))
          (func (export "run") (param "input" string) (result string)
            (canon lift (core func $i "run")
              (memory (core memory $i "memory"))
              (realloc (core func $i "realloc")))))"#,
    )
    .unwrap()
}

#[test]
fn normalizes_malformed_components_and_reports_the_applied_bounds() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("malformed.wasm");
    fs::write(&path, b"not a component").unwrap();
    let config = ConfigFile::default();

    let outcome = execute(&path, "null", &config).unwrap();
    assert_eq!(outcome.outcome, OutcomeKind::MalformedComponent);
    assert_eq!(outcome.fuel_limit, config.limits.fuel);
    assert_eq!(outcome.memory_limit_bytes, config.limits.memory_bytes);
    assert_eq!(outcome.input_bytes, 4);
}

#[test]
fn rejects_oversized_input_before_component_loading() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("absent.wasm");
    let config = ConfigFile {
        limits: Limits {
            input_bytes: 3,
            ..Limits::default()
        },
        ..ConfigFile::default()
    };

    assert!(matches!(
        execute(&path, "null", &config),
        Err(HarnessError::InputTooLarge { maximum: 3 })
    ));
}

#[test]
fn omitted_config_limits_keep_their_safe_defaults() {
    let config: ConfigFile = serde_json::from_str(r#"{"limits":{"fuel":77}}"#).unwrap();
    assert_eq!(config.limits.fuel, 77);
    assert_eq!(config.limits.memory_bytes, Limits::default().memory_bytes);
    assert!(config.capabilities.is_empty());
}

#[test]
fn executes_a_component_and_reports_success_with_applied_limits() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("echo.wasm");
    fs::write(&path, component()).unwrap();
    let config = ConfigFile::default();

    let outcome = execute(&path, r#"{"message":"fixture"}"#, &config).unwrap();
    assert_eq!(outcome.outcome, OutcomeKind::Success, "{:?}", outcome.error);
    assert_eq!(outcome.output, Some(serde_json::json!({})));
    assert_eq!(outcome.fuel_limit, config.limits.fuel);
    assert_eq!(outcome.input_bytes, 21);
}

#[test]
fn classifies_fuel_exhaustion_from_a_real_component() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("loop.wasm");
    let module = wat::parse_str(
        r#"(component
          (core module $m
            (memory (export "memory") 1)
            (func (export "realloc") (param i32 i32 i32 i32) (result i32) (i32.const 8))
            (func (export "run") (param i32 i32) (result i32)
              (loop $forever (br $forever))
              (i32.const 16)))
          (core instance $i (instantiate $m))
          (func (export "run") (param "input" string) (result string)
            (canon lift (core func $i "run")
              (memory (core memory $i "memory"))
              (realloc (core func $i "realloc")))))"#,
    )
    .unwrap();
    fs::write(&path, module).unwrap();
    let config = ConfigFile {
        limits: Limits {
            fuel: 10,
            deadline_ms: 5_000,
            ..Limits::default()
        },
        ..ConfigFile::default()
    };

    let outcome = execute(&path, "null", &config).unwrap();
    assert_eq!(
        outcome.outcome,
        OutcomeKind::FuelExhausted,
        "{:?}",
        outcome.error
    );
}

#[test]
fn cli_emits_json_outcome_and_honors_limit_overrides() {
    use std::process::Command;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("component.wasm");
    fs::write(&path, component()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wasm-component-execution-harness"))
        .args([
            "--component",
            path.to_str().unwrap(),
            "--input",
            "null",
            "--fuel",
            "123",
        ])
        .output()
        .unwrap();

    assert!(output.status.success());
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["outcome"], "success");
    assert_eq!(result["fuel_limit"], 123);
}
