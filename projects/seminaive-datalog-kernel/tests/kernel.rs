use seminaive_datalog_kernel::reference::evaluate_naive;
use seminaive_datalog_kernel::{
    evaluate, parse_program, parse_query, query, validate_query_arity, Config,
};

#[test]
fn parser_rejects_arity_mismatches_unsafe_heads_and_query_arity_mismatches() {
    assert!(parse_program("edge(a,b). edge(a).").is_err());
    assert!(parse_program("path(X,Y) :- edge(X,Z).").is_err());

    let program = parse_program("edge(a,b).").unwrap();
    let query_ast = parse_query("?- edge(a).").unwrap();
    assert!(validate_query_arity(&program, &query_ast).is_err());
}

#[test]
fn recursive_and_multiway_rules_match_naive_fixed_point() {
    let program = parse_program(
        "edge(a,b). edge(b,c). edge(c,a).\
         path(X,Y) :- edge(X,Y).\
         path(X,Z) :- path(X,Y), edge(Y,Z).\
         label(X,Z) :- edge(X,Y), edge(Y,Z), path(X,Z).",
    )
    .unwrap();
    let evaluation = evaluate(&program, &Config::default());
    assert!(evaluation.complete, "{:?}", evaluation.reason);
    assert_eq!(evaluation.relations, evaluate_naive(&program));

    let query_ast = parse_query("?- path(a,Y).").unwrap();
    validate_query_arity(&program, &query_ast).unwrap();
    let answers = query(&evaluation, &query_ast);
    assert_eq!(answers.len(), 3);
}

#[test]
fn fact_budget_returns_explicit_incomplete_result() {
    let program = parse_program("edge(a,b). edge(b,c). path(X,Y) :- edge(X,Y).").unwrap();
    let evaluation = evaluate(
        &program,
        &Config {
            max_facts: 2,
            max_iterations: 10,
        },
    );
    assert!(!evaluation.complete);
    assert!(evaluation.reason.is_some());
}
