use regex_automaton_analyzer::{analyze, AnalysisOptions};

const LINEAR: &str = include_str!("../fixtures/linear.regex");
const EXPONENTIAL: &str = include_str!("../fixtures/exponential.regex");

fn options(state_cap: usize) -> AnalysisOptions {
    AnalysisOptions { state_cap }
}

#[test]
fn exponential_family_grows_faster_than_linear_family() {
    let linear = analyze(LINEAR.trim(), &options(1_024));
    let exponential = analyze(EXPONENTIAL.trim(), &options(1_024));

    assert!(linear.supported);
    assert!(exponential.supported);
    assert!(linear.unsupported_syntax.is_empty());
    assert!(exponential.unsupported_syntax.is_empty());
    assert!(linear.nfa.as_ref().unwrap().states > 0);
    assert!(exponential.nfa.as_ref().unwrap().transitions > 0);
    let linear_dfa = linear.dfa.as_ref().unwrap();
    let exponential_dfa = exponential.dfa.as_ref().unwrap();
    assert!(linear_dfa.complete);
    assert!(exponential_dfa.complete);
    assert!(exponential_dfa.states > linear_dfa.states);
}

#[test]
fn configured_cap_stops_exponential_subset_expansion() {
    let report = analyze(EXPONENTIAL.trim(), &options(16));

    let dfa = report.dfa.as_ref().unwrap();
    assert!(dfa.cap_reached);
    assert!(!dfa.complete);
    assert_eq!(dfa.state_cap, 16);
    assert_eq!(dfa.states, 16);
    assert_eq!(dfa.lower_bound, 17);
}

#[test]
fn character_edges_form_distinct_symbol_classes_and_unsupported_offsets_are_bytes() {
    let alternatives = analyze("a|b", &AnalysisOptions::default());
    let nfa = alternatives.nfa.as_ref().unwrap();
    let dfa = alternatives.dfa.as_ref().unwrap();
    assert_eq!((nfa.states, nfa.transitions), (6, 6));
    assert_eq!(dfa.states, 4);
    assert_eq!(dfa.alphabet_classes, 3);

    let leading_hyphen = analyze("[-a]", &AnalysisOptions::default());
    assert!(leading_hyphen.supported);
    assert!(analyze(r"\_", &AnalysisOptions::default()).supported);

    let unsupported = analyze("é.(?=x)\\1^", &AnalysisOptions::default());
    let offsets: Vec<usize> = unsupported
        .unsupported_syntax
        .iter()
        .map(|item| item.byte_offset)
        .collect();
    assert_eq!(offsets, [2, 3, 8, 10]);
    assert!(unsupported.nfa.is_none());
}
