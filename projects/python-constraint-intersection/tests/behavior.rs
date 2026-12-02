use python_constraint_intersection::{parse_specifier, resolve, Environment, Requirement};

fn environment() -> Environment {
    Environment {
        python_version: "3.11".into(), python_full_version: "3.11.7".into(), implementation_name: "cpython".into(),
        sys_platform: "linux".into(), platform_system: "Linux".into(), platform_machine: "x86_64".into(), os_name: "posix".into(),
    }
}

#[test]
fn bounded_parser_normalizes_and_rejects_unsupported_operators() {
    assert_eq!(parse_specifier(">=3.10.0, <4").unwrap(), vec![">=3.10".to_string(), "<4".to_string()]);
    assert!(parse_specifier("===3.10").is_err());
    assert!(parse_specifier("~=3").is_err());
}

#[test]
fn compatible_and_wildcard_constraints_intersect_and_filter_by_environment() {
    let reqs = vec![
        Requirement { name: "Lib".into(), specifier: "~=1.4.2, !=1.4.5".into(), marker: None },
        Requirement { name: "lib".into(), specifier: "==1.4.*".into(), marker: Some("sys_platform == 'linux'".into()) },
        Requirement { name: "lib".into(), specifier: "<1".into(), marker: Some("sys_platform == 'win32'".into()) },
    ];
    let report = resolve(&reqs, &environment());
    assert!(report.feasible);
    assert!(!report.packages["lib"].candidates.is_empty());
}

#[test]
fn conflicting_requirements_return_a_minimal_unsatisfiable_subset() {
    let reqs = vec![
        Requirement { name: "x".into(), specifier: ">=2".into(), marker: None },
        Requirement { name: "x".into(), specifier: "<2".into(), marker: None },
        Requirement { name: "x".into(), specifier: "!=3".into(), marker: None },
    ];
    let report = resolve(&reqs, &environment());
    assert!(!report.feasible);
    assert_eq!(report.packages["x"].conflicting_requirements.len(), 2);
}
