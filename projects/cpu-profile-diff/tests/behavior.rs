use cpu_profile_diff::{compare, parse, Limits, Thresholds};
use std::io::Cursor;

#[test]
fn parser_recovers_and_enforces_limits() {
    let input = b"root;hot 10\nmalformed\nroot;too;deep 2\nroot;ok 3\n";
    let limits = Limits {
        max_line_bytes: 64,
        max_stack_depth: 2,
        max_samples: 20,
    };
    let parsed = parse(Cursor::new(input), &limits).unwrap();
    assert_eq!(parsed.stacks.get("root;hot"), Some(&10));
    assert_eq!(parsed.stacks.get("root;ok"), Some(&3));
    assert_eq!(parsed.diagnostics.len(), 2);
}

#[test]
fn comparison_attributes_known_deltas_filters_noise_and_is_stable() {
    let limits = Limits::default();
    let base = parse(Cursor::new(b"root;hot 10\nroot;cold 10\n"), &limits).unwrap();
    let candidate = parse(
        Cursor::new(b"root;hot 16\nroot;cold 11\nroot;new 4\n"),
        &limits,
    )
    .unwrap();
    let threshold = Thresholds {
        min_absolute_delta: 2,
        min_relative_delta: 0.2,
    };
    let a = compare(&base, &candidate, &threshold);
    let b = compare(&base, &candidate, &threshold);
    assert_eq!(
        serde_json::to_string(&a.regressions).unwrap(),
        serde_json::to_string(&b.regressions).unwrap()
    );
    let hot_fn = a
        .regressions
        .iter()
        .find(|r| r.symbol == "function:hot")
        .unwrap();
    assert_eq!(
        (hot_fn.baseline, hot_fn.candidate, hot_fn.delta),
        (10, 16, 6)
    );
    assert!(a.regressions.iter().all(|r| r.symbol != "function:cold"));
    assert!(a.unmatched_candidate.contains(&"function:new".to_string()));
    assert!(!a.unmatched_baseline.contains(&"function:cold".to_string()));
}
