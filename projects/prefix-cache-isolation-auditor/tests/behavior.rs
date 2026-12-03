use prefix_cache_isolation_auditor::{
    analyze, parse_input, render_report, Rule, Severity, MAX_JSON_BYTES,
};
use std::process::Command;

fn analyze_fixture(bytes: &[u8]) -> prefix_cache_isolation_auditor::AuditReport {
    let input = parse_input(bytes).expect("fixture should parse");
    analyze(&input)
}

#[test]
fn safe_sharing_has_no_cross_boundary_aliases() {
    let report = analyze_fixture(include_bytes!("../fixtures/safe-sharing.json"));
    assert!(report.findings.is_empty(), "{report:?}");
}

#[test]
fn omitted_tenant_identity_reports_a_repeatable_cross_tenant_pair() {
    let bytes = include_bytes!("../fixtures/missing-tenant-dimension.json");
    let input = parse_input(bytes).expect("fixture should parse");
    let first = analyze(&input);
    let second = analyze(&input);
    assert_eq!(
        render_report(&first, Severity::Critical),
        render_report(&second, Severity::Critical),
        "analysis output should be deterministic"
    );

    let finding = first
        .findings
        .iter()
        .find(|finding| finding.rule == Rule::MissingIdentityDimension)
        .expect("missing tenant identity should be reported");
    assert_eq!(finding.boundary_id, "tenant-isolation");
    assert_eq!(finding.dimension, "tenant");
    assert_eq!(finding.counterexample.left.request_id, "tenant-a-request");
    assert_eq!(finding.counterexample.right.request_id, "tenant-b-request");
    assert_ne!(
        finding.counterexample.left.values["tenant"], finding.counterexample.right.values["tenant"],
        "pair should cross the tenant boundary"
    );
    assert_eq!(
        finding.counterexample.cache_identity.left, finding.counterexample.cache_identity.right,
        "the pair must resolve to the same cache identity"
    );
}

#[test]
fn normalization_collision_reports_a_repeatable_alias_pair() {
    let bytes = include_bytes!("../fixtures/normalization-collision.json");
    let input = parse_input(bytes).expect("fixture should parse");
    let first = analyze(&input);
    let second = analyze(&input);
    assert_eq!(
        render_report(&first, Severity::Critical),
        render_report(&second, Severity::Critical),
        "analysis output should be deterministic"
    );

    let finding = first
        .findings
        .iter()
        .find(|finding| finding.rule == Rule::NormalizationCollision)
        .expect("tenant normalization collision should be reported");
    assert_eq!(finding.boundary_id, "tenant-isolation");
    assert_eq!(finding.dimension, "tenant");
    assert_eq!(
        finding.counterexample.left.request_id,
        "tenant-padded-lowercase"
    );
    assert_eq!(finding.counterexample.right.request_id, "tenant-uppercase");
    assert_ne!(
        finding.counterexample.left.values["tenant"], finding.counterexample.right.values["tenant"],
        "raw tenant values should differ"
    );
    assert_eq!(
        finding.counterexample.cache_identity.left, finding.counterexample.cache_identity.right,
        "normalization should make the effective identities equal"
    );
}

#[test]
fn conditional_identity_partition_reports_a_synthesized_bypass() {
    let policy = br#"{
        "schema_version":"1.0",
        "dimensions":[{"id":"tenant"},{"id":"mode"},{"id":"model"}],
        "boundaries":[{"id":"tenant-isolation","dimension":"tenant","severity":"high","values":["tenant-a","tenant-b"]}],
        "namespaces":[{"id":"shared-cache","identity":[
            {"dimension":"tenant","when":{"dimension":"mode","equals":"private"}},
            {"dimension":"model"}
        ]}],
        "requests":[{"id":"public-template","values":{"tenant":"tenant-a","mode":"public","model":"model-x"}}]
    }"#;
    let input = parse_input(policy).expect("conditional policy should parse");
    let report = analyze(&input);
    let finding = report
        .findings
        .iter()
        .find(|finding| finding.rule == Rule::ConditionalPartitionBypass)
        .expect("condition should bypass tenant partition in public mode");
    assert!(finding.counterexample.synthesized);
    assert_ne!(
        finding.counterexample.left.values["tenant"],
        finding.counterexample.right.values["tenant"]
    );
    assert_eq!(
        finding.counterexample.left.values["mode"],
        finding.counterexample.right.values["mode"]
    );
    assert_eq!(
        finding.counterexample.cache_identity.left,
        finding.counterexample.cache_identity.right
    );
}

#[test]
fn one_policy_can_report_conditional_and_normalization_paths_independently() {
    let policy = br#"{
        "schema_version":"1.0",
        "dimensions":[{"id":"tenant"},{"id":"mode"}],
        "boundaries":[{"id":"tenant-isolation","dimension":"tenant","severity":"high","values":["Tenant-A"," tenant-a "]}],
        "namespaces":[{"id":"shared-cache","identity":[
            {"dimension":"tenant","normalization":{"trim":true,"lowercase":true},"when":{"dimension":"mode","equals":"private"}}
        ]}],
        "requests":[
            {"id":"private-left","values":{"tenant":"Tenant-A","mode":"private"}},
            {"id":"private-right","values":{"tenant":" tenant-a ","mode":"private"}},
            {"id":"public-left","values":{"tenant":"Tenant-A","mode":"public"}},
            {"id":"public-right","values":{"tenant":" tenant-a ","mode":"public"}}
        ]
    }"#;
    let input = parse_input(policy).expect("policy should parse");
    let report = analyze(&input);
    assert!(report
        .findings
        .iter()
        .any(|finding| finding.rule == Rule::ConditionalPartitionBypass));
    assert!(report
        .findings
        .iter()
        .any(|finding| finding.rule == Rule::NormalizationCollision));
}

#[test]
fn numeric_condition_equality_uses_json_numeric_value() {
    let policy = br#"{
        "schema_version":"1.0",
        "dimensions":[{"id":"tenant"},{"id":"mode"}],
        "boundaries":[{"id":"tenant-isolation","dimension":"tenant","severity":"high","values":["tenant-a","tenant-b"]}],
        "namespaces":[{"id":"shared-cache","identity":[
            {"dimension":"tenant","when":{"dimension":"mode","equals":1}}
        ]}],
        "requests":[{"id":"numeric-mode","values":{"tenant":"tenant-a","mode":1.0}}]
    }"#;
    let input = parse_input(policy).expect("policy should parse");
    assert!(analyze(&input).findings.is_empty());
}

#[test]
fn parser_rejects_duplicate_keys_missing_dimensions_and_oversized_inputs() {
    let duplicate_key = br#"{"schema_version":"1.0","schema_version":"1.0"}"#;
    assert!(parse_input(duplicate_key)
        .unwrap_err()
        .contains("duplicate object key"));

    let incomplete = br#"{
        "schema_version":"1.0",
        "dimensions":[{"id":"tenant"},{"id":"model"}],
        "boundaries":[{"id":"tenant-boundary","dimension":"tenant","severity":"high","values":["a","b"]}],
        "namespaces":[{"id":"cache","identity":[]}],
        "requests":[{"id":"request","values":{"tenant":"a"}}]
    }"#;
    let error = parse_input(incomplete).unwrap_err();
    assert!(error.contains("$.requests[0].values.model"), "{error}");

    let oversized = vec![b' '; MAX_JSON_BYTES + 1];
    assert!(parse_input(&oversized)
        .unwrap_err()
        .contains("exceeds 1048576 byte limit"));
}

#[test]
fn cli_keeps_findings_in_json_when_the_severity_threshold_fails() {
    let input = format!(
        "{}/fixtures/missing-tenant-dimension.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let output = Command::new(env!("CARGO_BIN_EXE_prefix-cache-auditor"))
        .args(["--input", &input, "--fail-on", "critical"])
        .output()
        .expect("CLI should run");

    assert_eq!(output.status.code(), Some(2));
    let report = String::from_utf8(output.stdout).expect("report should be UTF-8");
    assert!(report.contains("\"rule\":\"missing_identity_dimension\""));
    assert!(report.contains("\"failed\":true"));
}
