use std::io::Cursor;
use structured_log_redactor::{process, Config, Error, PatternRule};

#[test]
fn redacts_paths_before_first_matching_ordered_pattern_and_keeps_jsonl_valid() {
    let config = Config {
        paths: vec!["user.email".into()],
        patterns: vec![
            PatternRule {
                name: "first".into(),
                needle: "TOKEN".into(),
            },
            PatternRule {
                name: "second".into(),
                needle: "@".into(),
            },
        ],
        ..Config::default()
    };
    let mut output = Vec::new();
    let (counts, diagnostics) = process(
        Cursor::new(br#"{"user":{"email":"secret@example.test"},"token":"TOKEN-value"}"#),
        &mut output,
        &config,
    )
    .unwrap();
    let text = String::from_utf8(output).unwrap();
    assert!(!text.contains("secret") && !text.contains("TOKEN-value"));
    let _: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(counts.path_fields, 1);
    assert_eq!(counts.pattern_values, 1);
    assert_eq!(
        diagnostics
            .iter()
            .map(|d| d.rule.as_str())
            .collect::<Vec<_>>(),
        ["user.email", "first"]
    );
}

#[test]
fn malformed_oversized_and_nested_records_fail_explicitly_and_count_category() {
    let mut output = Vec::new();
    let mut config = Config::default();
    assert!(matches!(
        process(Cursor::new(b"{bad}\n"), &mut output, &config),
        Err(Error::Malformed)
    ));
    config.max_record_bytes = 4;
    assert!(matches!(
        process(Cursor::new(b"{\"a\":1}"), &mut output, &config),
        Err(Error::RecordTooLarge)
    ));
    config.max_record_bytes = 100;
    config.max_nesting = 1;
    assert!(matches!(
        process(Cursor::new(b"{\"a\":{\"b\":1}}"), &mut output, &config),
        Err(Error::NestingLimit)
    ));
}

#[test]
fn record_buffer_is_bounded_and_pattern_decision_is_auditable() {
    let config = Config {
        max_record_bytes: 32,
        patterns: vec![PatternRule {
            name: "credential".into(),
            needle: "pw_".into(),
        }],
        ..Config::default()
    };
    let mut output = Vec::new();
    let (counts, diagnostics) = process(
        Cursor::new(b"{\"v\":\"pw_hidden\"}\n"),
        &mut output,
        &config,
    )
    .unwrap();
    assert_eq!(counts.pattern_values, 1);
    assert_eq!(diagnostics[0].category, "pattern");
    assert!(!String::from_utf8(output).unwrap().contains("pw_hidden"));
}

#[test]
fn security_fixture_skips_bad_records_and_keeps_benign_lookalikes() {
    let mut input = include_bytes!("../fixtures/security.jsonl").to_vec();
    input.extend_from_slice(format!("{{\"oversized\":\"{}\"}}\n", "x".repeat(300)).as_bytes());
    input.extend_from_slice(b"{\"healthy\":true}\n");

    let config = Config {
        max_record_bytes: 256,
        fail_closed: false,
        ..Config::default()
    };
    let mut output = Vec::new();
    let (counts, diagnostics) = process(Cursor::new(input), &mut output, &config).unwrap();
    let output_text = String::from_utf8(output).unwrap();
    let output_records: Vec<serde_json::Value> = output_text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let diagnostic_text = serde_json::to_string(&diagnostics).unwrap();

    assert_eq!(output_records.len(), 2);
    assert_eq!(output_records[0]["request"]["credentials"]["client_secret"], "[REDACTED]");
    assert_eq!(
        output_records[0]["request"]["message"],
        "ordinary service@node and sk-short"
    );
    assert_eq!(output_records[1]["healthy"], true);
    assert_eq!(counts.records, 2);
    assert_eq!(counts.malformed_records, 1);
    assert_eq!(counts.oversized_records, 1);
    assert_eq!(counts.skipped_records, 2);
    assert!(diagnostics.iter().any(|entry| entry.category == "field"));
    assert!(diagnostics
        .iter()
        .filter(|entry| entry.category == "record_error")
        .count()
        == 2);
    for sensitive in ["synthetic-credential-value", "malformed-record-marker"] {
        assert!(!output_text.contains(sensitive));
        assert!(!diagnostic_text.contains(sensitive));
    }
}

#[test]
fn pseudonyms_are_deterministic_and_output_growth_is_rejected_before_emission() {
    let config = Config {
        paths: vec!["account.email".into()],
        pseudonymize_key: Some(b"fixture-key-with-adequate-length".to_vec()),
        pseudonym_prefix: "person_".into(),
        pseudonym_hex_chars: 16,
        ..Config::default()
    };
    let mut output = Vec::new();
    process(
        Cursor::new(
            br#"{"account":{"email":"same-sensitive-value"}}
{"account":{"email":"same-sensitive-value"}}"#,
        ),
        &mut output,
        &config,
    )
    .unwrap();
    let pseudonyms: Vec<String> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line).unwrap()["account"]["email"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(pseudonyms[0], pseudonyms[1]);
    assert!(pseudonyms[0].starts_with("person_"));
    assert!(!pseudonyms[0].contains("same-sensitive-value"));

    let config = Config {
        max_output_bytes: 32,
        mask: "x".repeat(4096),
        fail_closed: false,
        ..Config::default()
    };
    let mut output = Vec::new();
    let (counts, diagnostics) = process(
        Cursor::new(b"{\"password\":\"output-bound-marker\"}\n{\"ok\":true}\n"),
        &mut output,
        &config,
    )
    .unwrap();
    let output_text = String::from_utf8(output).unwrap();
    let diagnostic_text = serde_json::to_string(&diagnostics).unwrap();
    assert_eq!(counts.output_limit_records, 1);
    assert_eq!(counts.records, 1);
    assert_eq!(output_text.lines().count(), 1);
    assert!(!output_text.contains("output-bound-marker"));
    assert!(!diagnostic_text.contains("output-bound-marker"));
}
