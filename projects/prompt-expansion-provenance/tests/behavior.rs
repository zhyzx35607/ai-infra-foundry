use prompt_expansion_provenance::{expand, Expansion, InputOrigin, Limits, Span};
use serde_json::json;
use std::collections::BTreeMap;

fn expand_templates(
    templates: &[(&str, &str)],
    entry: &str,
    variables: serde_json::Value,
    origins: BTreeMap<String, InputOrigin>,
    limits: Limits,
) -> Expansion {
    let templates = templates
        .iter()
        .map(|(name, source)| ((*name).to_owned(), (*source).to_owned()))
        .collect();
    expand(&templates, entry, &variables, &origins, limits).expect("expansion succeeds")
}

fn assert_segments_cover_output(expansion: &Expansion) {
    let mut cursor = 0;
    for segment in &expansion.segments {
        assert_eq!(segment.output.start, cursor, "segments must be contiguous");
        assert!(segment.output.end > segment.output.start);
        assert!(expansion.output.is_char_boundary(segment.output.start));
        assert!(expansion.output.is_char_boundary(segment.output.end));
        cursor = segment.output.end;
    }
    assert_eq!(
        cursor,
        expansion.output.len(),
        "segments cover all emitted bytes"
    );
}

#[test]
fn nested_include_conditional_and_html_escape_keep_complete_provenance() {
    let mut origins = BTreeMap::new();
    origins.insert(
        "user.name".to_owned(),
        InputOrigin {
            source: "request.json".into(),
            pointer: Some("/user/name".into()),
            span: Some(Span { start: 20, end: 22 }),
            annotations: Vec::new(),
        },
    );
    let expansion = expand_templates(
        &[
            (
                "main",
                "Hello {{ user.name | html | policy(sensitive) }} {{> card}}",
            ),
            (
                "card",
                "{% if user.active %}[{{ user.name | html }}{{> badge}}]{% else %}inactive{% endif %}",
            ),
            ("badge", "!"),
        ],
        "main",
        json!({"user":{"name":"<&", "active":true}}),
        origins,
        Limits::default(),
    );

    assert_eq!(expansion.output, "Hello &lt;&amp; [&lt;&amp;!]");
    assert_segments_cover_output(&expansion);
    assert!(expansion
        .segments
        .iter()
        .any(|segment| segment.template.template == "card"));
    assert!(expansion
        .segments
        .iter()
        .any(|segment| segment.template.template == "badge"));
    let escaped: Vec<_> = expansion
        .segments
        .iter()
        .filter(|segment| segment.input.is_some())
        .collect();
    assert_eq!(escaped.len(), 4);
    for segment in escaped {
        let origin = segment.input.as_ref().expect("variable provenance");
        assert_eq!(origin.source, "request.json");
        assert_eq!(origin.pointer.as_deref(), Some("/user/name"));
        let span = origin.span.expect("input span");
        assert!(span.start >= 20 && span.end <= 22 && span.start < span.end);
        assert!(segment.transformations.iter().any(|item| item == "html"));
    }
    assert!(expansion
        .diagnostics
        .iter()
        .any(|item| item.kind == "escaping"));
    assert!(expansion
        .segments
        .iter()
        .any(|segment| segment.annotations.iter().any(|item| item == "sensitive")));
    assert!(expansion
        .diagnostics
        .iter()
        .any(|item| item.kind == "policy_annotation"));
}

#[test]
fn missing_value_and_missing_condition_are_separately_diagnosed() {
    let expansion = expand_templates(
        &[(
            "main",
            "a{{ missing }}b{% if absent %}yes{% else %}no{% endif %}c",
        )],
        "main",
        json!({}),
        BTreeMap::new(),
        Limits::default(),
    );

    assert_eq!(expansion.output, "abc");
    assert_segments_cover_output(&expansion);
    let kinds: Vec<_> = expansion
        .diagnostics
        .iter()
        .map(|item| item.kind.as_str())
        .collect();
    assert_eq!(kinds, ["missing_variable", "unresolved_branch"]);
}

#[test]
fn filter_truncation_respects_utf8_byte_cap_and_reports_omission() {
    let expansion = expand_templates(
        &[("main", "{{ value | truncate(3) }}")],
        "main",
        json!({"value":"AéBC"}),
        BTreeMap::new(),
        Limits::default(),
    );

    assert_eq!(expansion.output, "Aé");
    assert_eq!(expansion.output.len(), 3);
    assert_segments_cover_output(&expansion);
    let diagnostic = expansion
        .diagnostics
        .iter()
        .find(|item| item.kind == "truncated")
        .expect("truncation diagnostic");
    assert_eq!(
        diagnostic.details.get("reason").map(String::as_str),
        Some("filter_limit")
    );

    let trimmed = expand_templates(
        &[("main", "{{ value | trim | truncate(3) }}")],
        "main",
        json!({"value":"  abc  "}),
        BTreeMap::new(),
        Limits::default(),
    );
    assert_eq!(trimmed.output, "abc");
    assert!(!trimmed
        .diagnostics
        .iter()
        .any(|item| item.kind == "truncated"));

    let limits = Limits {
        max_output_bytes: 2,
        ..Limits::default()
    };
    let output_limited = expand_templates(
        &[("main", "x{{ value }}tail")],
        "main",
        json!({"value":"abc"}),
        BTreeMap::new(),
        limits,
    );
    assert_eq!(output_limited.output, "xa");
    assert_segments_cover_output(&output_limited);
    assert!(output_limited
        .diagnostics
        .iter()
        .any(|item| item.kind == "truncated"
            && item.details.get("reason").map(String::as_str) == Some("output_limit")));
}

#[test]
fn include_cycle_is_diagnosed_and_recursive_edge_is_skipped() {
    let expansion = expand_templates(
        &[
            ("main", "{{> one}}"),
            ("one", "a{{> two}}z"),
            ("two", "b{{> one}}c"),
        ],
        "main",
        json!({}),
        BTreeMap::new(),
        Limits::default(),
    );

    assert_eq!(expansion.output, "abcz");
    assert_segments_cover_output(&expansion);
    let diagnostic = expansion
        .diagnostics
        .iter()
        .find(|item| item.kind == "include_cycle")
        .expect("include cycle diagnostic");
    assert!(diagnostic.message.contains("skipped"));
    assert_eq!(
        diagnostic.details.get("cycle").map(String::as_str),
        Some("main -> one -> two -> one")
    );
}
