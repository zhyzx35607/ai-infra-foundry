use std::fs;
use wasm_component_execution_harness::{execute, ConfigFile, HarnessError, Limits, OutcomeKind};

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
