use rust_drop_order_auditor::{analyze, Finding, Report};

fn events_for<'a>(report: &'a Report, exit_kind: &'a str) -> Vec<&'a Finding> {
    let mut events = report
        .findings
        .iter()
        .filter(|finding| finding.exit_kind == exit_kind)
        .collect::<Vec<_>>();
    events.sort_by_key(|finding| finding.order);
    events
}

#[test]
fn locals_release_in_reverse_declaration_order() {
    let report = analyze(include_str!("fixtures/reverse_declaration.rs"));
    let events = events_for(&report, "scope_exit");

    assert_eq!(
        events
            .iter()
            .map(|finding| finding.name.as_str())
            .collect::<Vec<_>>(),
        ["second_guard", "first_guard"]
    );
    assert_eq!(
        events
            .iter()
            .map(|finding| finding.declaration_line)
            .collect::<Vec<_>>(),
        [3, 2]
    );
    assert!(events.iter().all(|finding| finding.release_line == 4));
}

#[test]
fn nested_scope_releases_before_enclosing_scope() {
    let report = analyze(include_str!("fixtures/nested_scopes.rs"));
    let events = events_for(&report, "scope_exit");

    let inner = events
        .iter()
        .find(|finding| finding.name == "inner_guard")
        .expect("inner binding should have a scope-exit event");
    let outer = events
        .iter()
        .find(|finding| finding.name == "outer_guard")
        .expect("outer binding should have a scope-exit event");

    assert_eq!((inner.declaration_line, inner.release_line), (4, 5));
    assert_eq!((outer.declaration_line, outer.release_line), (2, 6));
    assert!(inner.scope_depth > outer.scope_depth);
}

#[test]
fn explicit_drop_removes_binding_from_implicit_scope_exit() {
    let report = analyze(include_str!("fixtures/explicit_drop.rs"));
    let explicit = events_for(&report, "explicit_drop");
    let implicit = events_for(&report, "scope_exit");

    assert_eq!(explicit.len(), 1);
    assert_eq!(explicit[0].name, "first_guard");
    assert_eq!(
        (explicit[0].declaration_line, explicit[0].release_line),
        (2, 4)
    );
    assert_eq!(implicit.len(), 1);
    assert_eq!(implicit[0].name, "second_guard");
    assert_eq!(implicit[0].release_line, 5);
}

#[test]
fn early_return_releases_active_scopes_then_parameters() {
    let report = analyze(include_str!("fixtures/early_return.rs"));
    let return_events = events_for(&report, "return");

    assert_eq!(
        return_events
            .iter()
            .map(|finding| finding.name.as_str())
            .collect::<Vec<_>>(),
        ["inner_guard", "outer_guard", "flag"]
    );
    assert!(return_events
        .iter()
        .all(|finding| finding.release_line == 6));
    assert_eq!(return_events[0].declaration_line, 4);
    assert_eq!(return_events[1].declaration_line, 2);
    assert_eq!(return_events[2].declaration_line, 1);

    let scope_events = events_for(&report, "scope_exit");
    let normal_inner_exit = scope_events
        .iter()
        .find(|finding| finding.name == "inner_guard")
        .expect("normal path should leave the nested scope");
    assert_eq!(normal_inner_exit.release_line, 8);
}
