use async_stack_aggregator::{aggregate, folded, Window};
use std::io::Cursor;
#[test]
fn weighted_paths_and_stable_folded_output() {
    let input=b"{\"timestamp\":1,\"weight\":3,\"frames\":[\"root\",\"leaf\"]}\n{\"timestamp\":2,\"weight\":2,\"frames\":[\"root\",\"leaf\"]}\n{\"timestamp\":3,\"weight\":5,\"frames\":[\"root\",\"other\"]}\n";
    let r = aggregate(Cursor::new(input), &Window::default(), 100);
    assert_eq!(r.total_weight, 10);
    let root = r.paths.iter().find(|p| p.stack == "root").unwrap();
    assert_eq!(root.inclusive, 10);
    assert_eq!(root.self_cost, 0);
    let leaf = r.paths.iter().find(|p| p.stack == "root;leaf").unwrap();
    assert_eq!(leaf.inclusive, 5);
    assert_eq!(leaf.self_cost, 5);
    assert_eq!(folded(&r), "root;leaf 5\nroot;other 5\n");
    assert_eq!(
        folded(&r),
        folded(&aggregate(Cursor::new(input), &Window::default(), 100))
    );
}
#[test]
fn window_malformed_deep_and_overflow_are_bounded() {
    let mut input = format!(
        "{{\"timestamp\":1,\"weight\":1,\"frames\":[\"{}\"]}}\n",
        (0..513)
            .map(|i| format!("f{i}"))
            .collect::<Vec<_>>()
            .join("\",\"")
    );
    input.push_str("{\"timestamp\":2,\"weight\":18446744073709551615,\"frames\":[\"x\"]}\n{\"timestamp\":3,\"weight\":1,\"frames\":[\"x\"]}\nnope\n");
    let r = aggregate(
        Cursor::new(input),
        &Window {
            start: Some(2),
            end: Some(3),
        },
        20,
    );
    assert!(r.diagnostics.len() >= 3);
    assert_eq!(r.total_weight, u64::MAX);
    assert!(r.paths.iter().any(|p| p.stack == "x"));
}
