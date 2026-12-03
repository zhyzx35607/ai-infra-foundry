use kv_protocol_compat_auditor::{compare, parse, Direction, Severity};
use std::process::Command;

fn fixture(path: &str) -> Vec<u8> {
    std::fs::read(format!("{}/fixtures/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn codes(report: &kv_protocol_compat_auditor::Report, code: &str) -> Vec<Direction> {
    report
        .findings
        .iter()
        .filter(|finding| finding.code == code)
        .map(|finding| finding.direction.clone())
        .collect()
}

#[test]
fn checked_in_pair_reports_default_and_error_evolution_deterministically() {
    let baseline = parse(&fixture("baseline.json")).unwrap();
    let candidate = parse(&fixture("candidate.json")).unwrap();
    let report = compare(&baseline, &candidate);
    assert!(!report.compatible);
    assert_eq!(report.findings, compare(&baseline, &candidate).findings);
    assert_eq!(
        codes(&report, "default_changed"),
        vec![Direction::OldServerNewClient, Direction::NewServerOldClient]
    );
    assert_eq!(
        codes(&report, "error_variant_unsupported"),
        vec![Direction::NewServerOldClient]
    );
    assert!(!report
        .findings
        .iter()
        .any(|finding| finding.code == "field_added"));
}

#[test]
fn requiredness_type_and_enum_changes_follow_payload_producer_direction() {
    let baseline = br#"{"version":1,"operations":{"put":{"request":{"fields":{"mode":{"type":{"kind":"enum","values":["a"]}},"guard":{"type":"bool"},"count":{"type":"int"}}},"response":{"fields":{"state":{"type":{"kind":"enum","values":["ok"]}}}}}}}"#;
    let candidate = br#"{"version":2,"operations":{"put":{"request":{"fields":{"mode":{"type":{"kind":"enum","values":["a","b"]}},"guard":{"type":"bool","required":true},"count":{"type":"string"}}},"response":{"fields":{"state":{"type":{"kind":"enum","values":["ok","stale"]}}}}}}}"#;
    let report = compare(&parse(baseline).unwrap(), &parse(candidate).unwrap());
    assert!(codes(&report, "enum_value_unsupported").contains(&Direction::NewClientOldServer));
    assert!(codes(&report, "enum_value_unsupported").contains(&Direction::NewServerOldClient));
    assert!(codes(&report, "field_became_required").contains(&Direction::OldClientNewServer));
    assert!(codes(&report, "field_type_changed").contains(&Direction::OldClientNewServer));
    assert!(codes(&report, "field_type_changed").contains(&Direction::NewClientOldServer));
}

#[test]
fn unknown_field_rejection_and_operation_availability_are_directional() {
    let baseline = br#"{"version":1,"unknown_fields":"reject","operations":{"get":{"request":{"fields":{"key":{"type":"bytes","required":true}}},"response":{"fields":{"value":{"type":"bytes"}}}}}}"#;
    let candidate = br#"{"version":2,"unknown_fields":"reject","operations":{"get":{"request":{"fields":{"key":{"type":"bytes","required":true},"trace":{"type":"string"}}},"response":{"fields":{"value":{"type":"bytes"},"revision":{"type":"uint"}}}},"put":{"request":{},"response":{}}}}"#;
    let report = compare(&parse(baseline).unwrap(), &parse(candidate).unwrap());
    let rejected = report
        .findings
        .iter()
        .filter(|finding| finding.code == "field_removed")
        .map(|finding| finding.direction.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        rejected,
        vec![Direction::NewClientOldServer, Direction::NewServerOldClient]
    );
    assert_eq!(
        codes(&report, "operation_added"),
        vec![Direction::NewClientOldServer]
    );

    let removed = br#"{"version":3,"operations":{"get":{"request":{"fields":{"key":{"type":"bytes","required":true}}}}}}"#;
    let removal = compare(&parse(baseline).unwrap(), &parse(removed).unwrap());
    assert_eq!(
        codes(&removal, "operation_removed"),
        vec![Direction::OldClientNewServer]
    );
}

#[test]
fn compatible_optional_additions_and_float_defaults_are_not_breaking() {
    let baseline = parse(&fixture("compatible/baseline.json")).unwrap();
    let candidate = parse(&fixture("compatible/candidate.json")).unwrap();
    let compatible = compare(&baseline, &candidate);
    assert!(compatible.compatible);
    assert!(compatible.findings.is_empty());

    let schema = |default: &str| {
        format!(
            r#"{{"version":1,"operations":{{"get":{{"request":{{"fields":{{"rate":{{"type":"float","default":{default}}}}}}}}}}}}}}"#
        )
    };
    let equal_float = compare(
        &parse(schema("9007199254740993").as_bytes()).unwrap(),
        &parse(schema("9007199254740992").as_bytes()).unwrap(),
    );
    assert!(equal_float.findings.is_empty());
}

#[test]
fn parser_bounds_validate_shapes_and_cli_honors_failure_thresholds() {
    assert!(parse(br#"{"version":1,"operations":{},"extra":true}"#).is_err());
    assert!(parse(br#"{"version":1,"operations":{"get":{"request":{"fields":{"x":{"type":"string","default":null}}}}}}"#).is_err());
    assert!(parse(&vec![b' '; 1_048_577]).is_err());

    let binary = env!("CARGO_BIN_EXE_kv-protocol-compat-auditor");
    let run = |pair: &str, threshold: &str| {
        Command::new(binary)
            .arg(format!(
                "{}/fixtures/{pair}/baseline.json",
                env!("CARGO_MANIFEST_DIR")
            ))
            .arg(format!(
                "{}/fixtures/{pair}/candidate.json",
                env!("CARGO_MANIFEST_DIR")
            ))
            .args(["--fail-on", threshold])
            .output()
            .unwrap()
    };
    let first = run("", "breaking");
    let second = run("", "breaking");
    assert_eq!(first.status.code(), Some(1));
    assert_eq!(first.stdout, second.stdout);
    assert!(first.stdout.starts_with(b"{\"baseline_version\":1"));
    assert_eq!(run("compatible", "breaking").status.code(), Some(0));
    assert_eq!(run("compatible", "warning").status.code(), Some(0));
    assert_eq!(run("", "warning").status.code(), Some(1));
}
