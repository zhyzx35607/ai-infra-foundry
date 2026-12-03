use rust_drop_order_auditor::analyze;

#[test]
fn question_mark_is_reported_as_a_possible_early_return() {
    let report = analyze("fn work() {\n    let lock_guard = acquire();\n    operation()?;\n}\n");
    let early = report
        .findings
        .iter()
        .find(|finding| finding.exit_kind == "try_return")
        .expect("question mark should report the early-return cleanup");

    assert_eq!(early.name, "lock_guard");
    assert_eq!((early.declaration_line, early.release_line), (2, 3));
    assert_eq!(early.confidence, "medium");
}

#[test]
fn early_return_orders_body_locals_before_function_parameters() {
    let report = analyze(
        "fn work(first_guard: Guard, second_guard: Guard) {\n    let local_guard = acquire();\n    return;\n}\n",
    );
    let mut events = report
        .findings
        .iter()
        .filter(|finding| finding.exit_kind == "return")
        .collect::<Vec<_>>();
    events.sort_by_key(|finding| finding.order);

    assert_eq!(
        events
            .iter()
            .map(|finding| finding.name.as_str())
            .collect::<Vec<_>>(),
        ["local_guard", "second_guard", "first_guard"]
    );
    assert_eq!(
        events
            .iter()
            .map(|finding| finding.scope_depth)
            .collect::<Vec<_>>(),
        [1, 0, 0]
    );
}

#[test]
fn lifetime_parameters_and_character_literals_keep_token_boundaries() {
    let report = analyze(
        "fn work<'a>(resource: &'a Guard) {\n    let lock_guard = acquire();\n    let quote = '\\'';\n}\n",
    );
    let scope_events = report
        .findings
        .iter()
        .filter(|finding| finding.exit_kind == "scope_exit")
        .collect::<Vec<_>>();

    assert_eq!(scope_events.len(), 3);
    assert_eq!(scope_events[0].name, "quote");
    assert_eq!(scope_events[1].name, "lock_guard");
    assert_eq!(scope_events[2].name, "resource");
    assert!(report.diagnostics.is_empty());
}

#[test]
fn macros_and_closure_bodies_produce_located_diagnostics() {
    let report = analyze(
        "fn work() {\n    let resource = acquire();\n    inspect!(resource);\n    let callback = || return;\n}\n",
    );

    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.line == 3 && diagnostic.message.contains("macro")));
    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.line == 4 && diagnostic.message.contains("closure")));
    assert!(!report
        .findings
        .iter()
        .any(|finding| finding.exit_kind == "return"));
}

#[test]
fn conditional_drops_and_let_else_returns_keep_path_information() {
    let conditional = analyze(
        "fn work(flag: bool) {\n    let lock_guard = acquire();\n    if flag && { drop(lock_guard); true } { }\n}\n",
    );
    assert!(conditional
        .findings
        .iter()
        .any(|finding| finding.exit_kind == "explicit_drop"));
    assert!(conditional
        .findings
        .iter()
        .any(|finding| finding.name == "lock_guard" && finding.exit_kind == "scope_exit"));
    assert!(conditional
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.message.contains("conditional branch")));

    let let_else = analyze(
        "fn work(flag: bool) {\n    let lock_guard = acquire();\n    let Some(value) = maybe() else { return; };\n}\n",
    );
    let return_events = let_else
        .findings
        .iter()
        .filter(|finding| finding.exit_kind == "return")
        .collect::<Vec<_>>();
    assert_eq!(return_events[0].name, "lock_guard");
    assert_eq!(return_events[1].name, "flag");
    assert!(let_else
        .findings
        .iter()
        .any(|finding| finding.name == "lock_guard" && finding.exit_kind == "scope_exit"));
    assert!(let_else
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.message.contains("let-else")));
}

#[test]
fn comments_and_strings_do_not_create_syntax_or_drop_calls() {
    let report = analyze(
        "fn work() {\n    // let ignored_guard = acquire();\n    let lock_guard: LockGuard = acquire();\n    let message = \"drop(lock_guard); fn fake() {}\";\n}\n",
    );
    let exits = report
        .findings
        .iter()
        .filter(|finding| finding.exit_kind == "scope_exit")
        .collect::<Vec<_>>();

    assert_eq!(
        exits
            .iter()
            .map(|finding| finding.name.as_str())
            .collect::<Vec<_>>(),
        ["message", "lock_guard"]
    );
    let guard = exits[1];
    assert_eq!((guard.declaration_line, guard.declaration_column), (3, 9));
    assert_eq!((guard.release_line, guard.release_column), (5, 1));
    assert!(guard.guard_like);
    assert!(report
        .findings
        .iter()
        .all(|finding| finding.function == "work"));
    assert!(report.diagnostics.is_empty());
}

#[test]
fn guard_heuristics_use_binding_names_types_and_initializers() {
    let report = analyze(
        "fn work() {\n    let lock_guard = acquire();\n    let typed: Permit = create();\n    let from_initializer = begin_transaction();\n    let plain_value = 1;\n}\n",
    );
    let guards = report
        .findings
        .iter()
        .filter(|finding| finding.exit_kind == "scope_exit")
        .map(|finding| (finding.name.as_str(), finding.guard_like))
        .collect::<Vec<_>>();

    assert_eq!(
        guards,
        [
            ("plain_value", false),
            ("from_initializer", true),
            ("typed", true),
            ("lock_guard", true)
        ]
    );
}

#[test]
fn token_and_expression_limits_bound_analysis() {
    let oversized = analyze(&"token ".repeat(100_001));
    assert!(oversized.findings.is_empty());
    assert!(oversized.diagnostics.iter().any(|diagnostic| {
        diagnostic.line == 1
            && diagnostic.column == 1
            && diagnostic.message.contains("token limit exceeded")
    }));

    let mut nested = String::from("fn work() {\n    let guard = acquire();\n    let value = ");
    nested.push_str(&"(".repeat(300));
    nested.push('1');
    nested.push_str(&")".repeat(300));
    nested.push_str(";\n}\n");
    let report = analyze(&nested);

    assert!(report.diagnostics.iter().any(|diagnostic| {
        diagnostic.line == 3
            && diagnostic
                .message
                .contains("expression traversal nesting limit exceeded")
    }));
    assert!(report
        .findings
        .iter()
        .any(|finding| finding.name == "guard" && finding.exit_kind == "scope_exit"));
}

#[test]
fn deeply_nested_blocks_report_the_scope_limit() {
    let mut source = String::from("fn work() {");
    source.push_str(&"{".repeat(140));
    source.push_str("let guard = acquire();");
    source.push_str(&"}".repeat(140));
    source.push('}');
    let report = analyze(&source);

    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| { diagnostic.message.contains("scope nesting limit exceeded") }));
}
