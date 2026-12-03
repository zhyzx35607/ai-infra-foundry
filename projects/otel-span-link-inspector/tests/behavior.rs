use otel_span_link_inspector::{build_graph, read_jsonl, EdgeKind, Limits};
use std::io::Cursor;

const FIXTURE: &str = include_str!("../fixtures/inspection.jsonl");

#[test]
fn fixture_keeps_parent_edges_separate_from_causal_links() {
    let input = read_jsonl(Cursor::new(FIXTURE), Limits::default()).expect("fixture parses");
    assert!(input.diagnostics.is_empty());

    let graph = build_graph(&input.spans);
    assert_eq!(graph.summary.trace_count, 2);
    assert_eq!(graph.summary.span_count, 5);
    assert_eq!(graph.summary.parent_edge_count, 3);
    assert_eq!(graph.summary.link_edge_count, 4);

    let parent_edge = graph
        .edges
        .iter()
        .find(|edge| {
            edge.kind == EdgeKind::Parent
                && edge.from.span_id == "0000000000000001"
                && edge.to.span_id == "0000000000000002"
        })
        .expect("the child has a parent edge");
    assert!(parent_edge.resolved);
    let causal_link = graph
        .edges
        .iter()
        .find(|edge| {
            edge.kind == EdgeKind::Link
                && edge.from.span_id == "0000000000000001"
                && edge.to.span_id == "0000000000000002"
        })
        .expect("the explicit link remains a link edge");
    assert!(causal_link.resolved);
    assert!(causal_link.attributes.as_ref().is_some_and(|values| {
        values
            .get("relation")
            .is_some_and(|value| value["stringValue"] == "causal")
    }));

    for code in [
        "parent_cycle",
        "link_cycle",
        "dangling_link",
        "cross_trace_link",
    ] {
        assert!(
            graph.findings.iter().any(|finding| finding.code == code),
            "expected {code} finding"
        );
    }
    assert!(graph
        .findings
        .iter()
        .all(|finding| finding.evidence_path.starts_with("spans[")));
}

#[test]
fn missing_parent_and_malformed_json_have_stable_source_paths() {
    let legacy_shape = include_str!("../fixtures/causality.jsonl");
    let input = read_jsonl(Cursor::new(legacy_shape), Limits::default()).expect("fixture parses");
    let graph = build_graph(&input.spans);
    let missing_parent = graph
        .findings
        .iter()
        .find(|finding| finding.code == "missing_parent")
        .expect("missing parent is diagnosed");
    assert_eq!(missing_parent.evidence_path, "spans[3].parentSpanId");

    let malformed = b"{\"traceId\":\"bad\",\"spanId\":\"0000000000000001\"}\nnot-json\n";
    let result = read_jsonl(Cursor::new(malformed), Limits::default()).expect("read is bounded");
    assert!(result.spans.is_empty());
    assert_eq!(result.diagnostics.len(), 2);
    assert_eq!(result.diagnostics[0].code, "invalid_span");
    assert_eq!(result.diagnostics[0].evidence_path, "lines[1].traceId");
    assert_eq!(result.diagnostics[1].code, "invalid_json");
    assert_eq!(result.diagnostics[1].evidence_path, "lines[2]");
}

#[test]
fn ingestion_caps_line_bytes_without_retaining_an_unbounded_record() {
    let valid = r#"{"traceId":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","spanId":"0000000000000001"}"#;
    let input = format!("{valid}\n{{\"padding\":\"{}\"}}\n", "x".repeat(512));
    let limits = Limits {
        max_line_bytes: 128,
        ..Limits::default()
    };
    let result = read_jsonl(Cursor::new(input), limits).expect("read is bounded");
    assert_eq!(result.spans.len(), 1);
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.diagnostics[0].code, "line_too_long");
    assert_eq!(result.diagnostics[0].evidence_path, "lines[2]");
}
