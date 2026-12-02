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
