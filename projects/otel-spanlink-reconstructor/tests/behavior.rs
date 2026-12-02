use otel_spanlink_reconstructor::{
    ingest, reconstruct, Config, ResourceSpans, ScopeSpans, Span, SpanLink, TraceDocument,
};
use std::io::Cursor;

const TRACE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
fn span(id: u64, parent: u64, start: u64, end: u64) -> Span {
    Span {
        trace_id: TRACE.into(),
        span_id: format!("{id:016x}"),
        parent_span_id: if parent == 0 {
            String::new()
        } else {
            format!("{parent:016x}")
        },
        name: format!("s{id}"),
        start_ns: start,
        end_ns: end,
        links: vec![],
        status: None,
    }
}
fn doc(spans: Vec<Span>) -> TraceDocument {
    TraceDocument {
        resource_spans: vec![ResourceSpans {
            scope_spans: vec![ScopeSpans { spans }],
        }],
    }
}
#[test]
fn bounded_ingestion_and_parent_link_path_with_skew_and_missing_span() {
    let mut child = span(3, 0, 25, 35);
    child.links.push(SpanLink {
        trace_id: TRACE.into(),
        span_id: format!("{:016x}", 2),
    });
    let tail = span(4, 3, 32, 42);
    let mut incomplete = span(5, 0, 45, 50);
    incomplete.parent_span_id = format!("{:016x}", 99);
    let input = serde_json::to_vec(&doc(vec![
        span(1, 0, 0, 10),
        span(2, 1, 15, 20),
        child,
        tail,
        incomplete,
    ]))
    .unwrap();
    let result = ingest(
        Cursor::new(input.clone()),
        Config {
            clock_skew_tolerance_ns: 2,
            ..Config::default()
        },
    )
    .unwrap();
    assert_eq!(
        result.critical_path,
        vec![
            format!("{:016x}", 1),
            format!("{:016x}", 2),
            format!("{:016x}", 3),
            format!("{:016x}", 4)
        ]
    );
    assert_eq!(result.critical_path_ns, 45);
    assert!(result.diagnostics.iter().any(|d| d.code == "clock_skew"));
    assert!(result
        .diagnostics
        .iter()
        .any(|d| d.code == "missing_edge_target"));
    assert!(ingest(
        Cursor::new(input),
        Config {
            max_input_bytes: 8,
            ..Config::default()
        }
    )
    .is_err());
    assert!(reconstruct(
        doc(vec![span(1, 0, 0, 1), span(2, 0, 2, 3)]),
        Config {
            max_spans: 1,
            ..Config::default()
        }
    )
    .is_err());
}
#[test]
fn edge_limit_and_output_are_deterministic() {
    let mut child = span(2, 1, 10, 20);
    child.links.push(SpanLink {
        trace_id: TRACE.into(),
        span_id: format!("{:016x}", 1),
    });
    let document = doc(vec![span(1, 0, 0, 5), child]);
    let a = reconstruct(document.clone(), Config::default()).unwrap();
    let b = reconstruct(document.clone(), Config::default()).unwrap();
    assert_eq!(
        serde_json::to_vec(&a).unwrap(),
        serde_json::to_vec(&b).unwrap()
    );
    assert!(reconstruct(
        document,
        Config {
            max_edges: 1,
            ..Config::default()
        }
    )
    .is_err());
}
