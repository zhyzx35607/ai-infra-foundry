use memory_order_litmus::{explore, parse, Limits, Model};

#[test]
fn classifies_a_forbidden_register_tuple_and_retains_allowed_outcomes() {
    let p=parse("program sb\ninit x 0\ninit y 0\nforbidden t0.r=0 t1.r=0\nthread\nstore x = 1 relaxed\nload r = y relaxed\nthread\nstore y = 1 relaxed\nload r = x relaxed\n").unwrap();
    let result = explore(&p, Model::Tso, &Limits::default()).unwrap();
    assert_eq!(result.outcomes.iter().filter(|o| o.forbidden).count(), 1);
    assert!(result.outcomes.iter().any(|o| !o.forbidden));
}

#[test]
fn rejects_malformed_forbidden_predicate() {
    assert!(parse("thread\nforbidden t0.r=nope\n").is_err());
}
