use perf_sample_fold::{parse, Aggregator, Filter, Limits};

#[test]
fn parses_limits_filters_and_exports_costs() {
    let input = b"# comment\n1 2 cycles 3 root;leaf\n1 3 cycles 5 root;leaf\n1 2 instructions 2 root;other\ninvalid\n";
    let (samples, errors) = parse(&input[..], &Limits::default());
    assert_eq!(samples.len(), 3);
    assert_eq!(errors.len(), 1);
    let filter = Filter {
        tid: Some(2),
        event: Some("cycles".into()),
        ..Filter::default()
    };
    let tree = Aggregator::from_samples(&samples, &filter, true);
    assert_eq!(tree.total(), 3);
    let mut folded = Vec::new();
    tree.collapsed(&mut folded).unwrap();
    assert_eq!(folded, b"root;leaf 3\n");
    let mut json = Vec::new();
    tree.json(&mut json).unwrap();
    assert_eq!(
        json,
        br#"{"root;leaf":{"inclusive":3,"self":3}}"#
            .iter()
            .copied()
            .chain(b"\n".iter().copied())
            .collect::<Vec<_>>()
    );
}

#[test]
fn reports_bounds_and_preserves_inclusive_parent_cost() {
    let limits = Limits {
        max_line_bytes: 64,
        max_frames: 1,
        max_frame_bytes: 8,
    };
    let (samples, errors) = parse(&b"1 2 cycles 4 root;leaf\n1 2 cycles 2 root\n"[..], &limits);
    assert_eq!(samples.len(), 1);
    assert_eq!(errors.len(), 1);
    let tree = Aggregator::from_samples(&samples, &Filter::default(), false);
    let mut json = Vec::new();
    tree.json(&mut json).unwrap();
    assert_eq!(json, b"{\"root\":{\"inclusive\":2,\"self\":2}}\n");
}
