//! A bounded estimator for Thompson-NFA and subset-construction DFA growth.
//!
//! The accepted grammar is documented in the project README. Capturing groups
//! are treated as ordinary grouping because this analyzer models accepted
//! strings, not capture results.

mod automaton;
mod parser;

use std::fmt::Write as FmtWrite;

const MAX_PATTERN_BYTES: usize = 16_384;
const MAX_STATE_CAP: usize = 1_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsupportedSyntax {
    /// Zero-based UTF-8 byte offset in the input pattern.
    pub byte_offset: usize,
    pub syntax: String,
    pub explanation: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    /// Zero-based UTF-8 byte offset in the input pattern.
    pub byte_offset: usize,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnalysisOptions {
    /// Maximum number of distinct DFA subsets retained during expansion.
    pub state_cap: usize,
}

impl Default for AnalysisOptions {
    fn default() -> Self {
        Self { state_cap: 4096 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NfaEstimate {
    /// Thompson states, including fragment entry and exit states.
    pub states: usize,
    /// Epsilon and character-consuming transitions combined.
    pub transitions: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DfaEstimate {
    /// Distinct subsets retained before expansion completed or stopped.
    pub states: usize,
    /// Exact when complete, otherwise a known lower bound.
    pub lower_bound: usize,
    pub state_cap: usize,
    /// Distinct NFA edge-signatures over the Unicode scalar alphabet.
    pub alphabet_classes: usize,
    pub complete: bool,
    pub cap_reached: bool,
    pub work_limit_reached: bool,
    pub work_steps: usize,
}

impl DfaEstimate {
    fn complete(
        states: usize,
        state_cap: usize,
        alphabet_classes: usize,
        work_steps: usize,
    ) -> Self {
        Self {
            states,
            lower_bound: states,
            state_cap,
            alphabet_classes,
            complete: true,
            cap_reached: false,
            work_limit_reached: false,
            work_steps,
        }
    }

    fn cap_limited(
        states: usize,
        state_cap: usize,
        alphabet_classes: usize,
        work_steps: usize,
    ) -> Self {
        Self {
            states,
            lower_bound: states.saturating_add(1),
            state_cap,
            alphabet_classes,
            complete: false,
            cap_reached: true,
            work_limit_reached: false,
            work_steps,
        }
    }

    fn work_limited(
        states: usize,
        state_cap: usize,
        alphabet_classes: usize,
        work_steps: usize,
    ) -> Self {
        Self {
            states,
            lower_bound: states,
            state_cap,
            alphabet_classes,
            complete: false,
            cap_reached: false,
            work_limit_reached: true,
            work_steps,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RiskDiagnostic {
    pub code: String,
    pub severity: String,
    pub explanation: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnalysisReport {
    pub pattern: String,
    pub state_cap: usize,
    pub supported: bool,
    pub unsupported_syntax: Vec<UnsupportedSyntax>,
    pub parse_error: Option<ParseError>,
    pub configuration_error: Option<String>,
    pub analysis_limit: Option<String>,
    pub nfa: Option<NfaEstimate>,
    pub dfa: Option<DfaEstimate>,
    pub growth_explanations: Vec<String>,
    pub risks: Vec<RiskDiagnostic>,
}

impl AnalysisReport {
    fn new(pattern: &str, state_cap: usize) -> Self {
        Self {
            pattern: pattern.to_owned(),
            state_cap,
            supported: false,
            unsupported_syntax: Vec::new(),
            parse_error: None,
            configuration_error: None,
            analysis_limit: None,
            nfa: None,
            dfa: None,
            growth_explanations: Vec::new(),
            risks: Vec::new(),
        }
    }

    /// Serialize the report as compact JSON with stable field and array order.
    pub fn to_json(&self) -> String {
        let unsupported = self
            .unsupported_syntax
            .iter()
            .map(|item| {
                format!(
                    "{{\"byte_offset\":{},\"syntax\":{},\"explanation\":{}}}",
                    item.byte_offset,
                    json_string(&item.syntax),
                    json_string(&item.explanation)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let parse_error = self.parse_error.as_ref().map_or_else(
            || "null".to_owned(),
            |error| {
                format!(
                    "{{\"byte_offset\":{},\"message\":{}}}",
                    error.byte_offset,
                    json_string(&error.message)
                )
            },
        );
        let nfa = self.nfa.as_ref().map_or_else(
            || "null".to_owned(),
            |estimate| {
                format!(
                    "{{\"states\":{},\"transitions\":{}}}",
                    estimate.states, estimate.transitions
                )
            },
        );
        let dfa = self.dfa.as_ref().map_or_else(
            || "null".to_owned(),
            |estimate| {
                format!(
                    "{{\"states\":{},\"lower_bound\":{},\"state_cap\":{},\
                     \"alphabet_classes\":{},\"complete\":{},\"cap_reached\":{},\
                     \"work_limit_reached\":{},\"work_steps\":{}}}",
                    estimate.states,
                    estimate.lower_bound,
                    estimate.state_cap,
                    estimate.alphabet_classes,
                    estimate.complete,
                    estimate.cap_reached,
                    estimate.work_limit_reached,
                    estimate.work_steps
                )
            },
        );
        let growth_explanations = self
            .growth_explanations
            .iter()
            .map(|explanation| json_string(explanation))
            .collect::<Vec<_>>()
            .join(",");
        let risks = self
            .risks
            .iter()
            .map(|risk| {
                format!(
                    "{{\"code\":{},\"severity\":{},\"explanation\":{}}}",
                    json_string(&risk.code),
                    json_string(&risk.severity),
                    json_string(&risk.explanation)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"pattern\":{},\"state_cap\":{},\"supported\":{},\
             \"unsupported_syntax\":[{}],\"parse_error\":{},\
             \"configuration_error\":{},\"analysis_limit\":{},\
             \"nfa\":{},\"dfa\":{},\"growth_explanations\":[{}],\"risks\":[{}]}}",
            json_string(&self.pattern),
            self.state_cap,
            self.supported,
            unsupported,
            parse_error,
            json_option_string(&self.configuration_error),
            json_option_string(&self.analysis_limit),
            nfa,
            dfa,
            growth_explanations,
            risks
        )
    }
}

fn json_option_string(value: &Option<String>) -> String {
    value
        .as_deref()
        .map_or_else(|| "null".to_owned(), json_string)
}

fn json_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for character in value.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\u{08}' => escaped.push_str("\\b"),
            '\u{0C}' => escaped.push_str("\\f"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            character if character <= '\u{1F}' => {
                write!(&mut escaped, "\\u{:04x}", character as u32)
                    .expect("writing to a String cannot fail");
            }
            character => escaped.push(character),
        }
    }
    escaped.push('"');
    escaped
}

fn contains_alternation(expression: &parser::Expr) -> bool {
    match expression {
        parser::Expr::Alt(_) => true,
        parser::Expr::Concat(parts) => parts.iter().any(contains_alternation),
        parser::Expr::Repeat(inner, _, _) => contains_alternation(inner),
        parser::Expr::Empty | parser::Expr::Set(_) => false,
    }
}

fn contains_repeated_alternation(expression: &parser::Expr) -> bool {
    match expression {
        parser::Expr::Repeat(inner, _, _) => {
            contains_alternation(inner) || contains_repeated_alternation(inner)
        }
        parser::Expr::Concat(parts) | parser::Expr::Alt(parts) => {
            parts.iter().any(contains_repeated_alternation)
        }
        parser::Expr::Empty | parser::Expr::Set(_) => false,
    }
}

/// Analyze one pattern with a maximum number of retained DFA subsets.
///
/// Patterns exceeding a fixed input, repetition, NFA, alphabet-partition, or
/// DFA-work bound return a report describing the limit reached. A state cap
/// must be between one and one million inclusive.
pub fn analyze(pattern: &str, options: &AnalysisOptions) -> AnalysisReport {
    let mut report = AnalysisReport::new(pattern, options.state_cap);
    if options.state_cap == 0 || options.state_cap > MAX_STATE_CAP {
        report.configuration_error =
            Some(format!("state cap must be between 1 and {MAX_STATE_CAP}"));
        return report;
    }
    if pattern.len() > MAX_PATTERN_BYTES {
        report.analysis_limit = Some(format!(
            "pattern length exceeds the limit of {MAX_PATTERN_BYTES} UTF-8 bytes"
        ));
        return report;
    }

    report.unsupported_syntax = parser::find_unsupported(pattern);
    if !report.unsupported_syntax.is_empty() {
        return report;
    }

    let expression = match parser::parse(pattern) {
        Ok(expression) => expression,
        Err(error) => {
            report.parse_error = Some(error);
            return report;
        }
    };
    report.supported = true;
    let repeats_alternatives = contains_repeated_alternation(&expression);
    if repeats_alternatives {
        report.growth_explanations.push(
            "Alternation inside a repeated expression can keep multiple NFA paths active and increase the number of reachable DFA subsets.".to_owned(),
        );
    }

    match automaton::analyze(&expression, options.state_cap) {
        Ok((nfa, dfa_result)) => {
            report.growth_explanations.push(format!(
                "Thompson construction produced {} states and {} transitions, including epsilon transitions.",
                nfa.states, nfa.transitions
            ));
            let nfa_states = nfa.states;
            report.nfa = Some(nfa);
            match dfa_result {
                Ok(dfa) => {
                    if dfa.complete {
                        report.growth_explanations.push(format!(
                            "Subset construction completed with {} reachable DFA states across {} symbolic character classes.",
                            dfa.states, dfa.alphabet_classes
                        ));
                    } else if dfa.cap_reached {
                        report.growth_explanations.push(format!(
                            "At least {} distinct DFA subsets are reachable. Expansion stopped after retaining {} states at the configured cap of {}.",
                            dfa.lower_bound, dfa.states, dfa.state_cap
                        ));
                        report.risks.push(RiskDiagnostic {
                            code: "dfa_state_cap".to_owned(),
                            severity: "high".to_owned(),
                            explanation: format!(
                                "Subset construction discovered more than {} states, so the exact DFA size is larger than the configured cap.",
                                dfa.state_cap
                            ),
                        });
                    } else if dfa.work_limit_reached {
                        report.growth_explanations.push(format!(
                            "At least {} DFA subsets were found before the bounded expansion work limit stopped analysis.",
                            dfa.lower_bound
                        ));
                        report.risks.push(RiskDiagnostic {
                            code: "dfa_work_limit".to_owned(),
                            severity: "medium".to_owned(),
                            explanation: "DFA expansion reached its fixed work budget before the exact state count was known.".to_owned(),
                        });
                    }
                    if dfa.complete && dfa.states > nfa_states {
                        report.risks.push(RiskDiagnostic {
                            code: "dfa_subset_growth".to_owned(),
                            severity: "medium".to_owned(),
                            explanation: format!(
                                "Subset construction produced {} DFA states from {} Thompson NFA states, indicating state growth in this expression.{}",
                                dfa.states,
                                nfa_states,
                                if repeats_alternatives {
                                    " Alternation inside repetition is a possible source of the simultaneous NFA paths."
                                } else {
                                    ""
                                }
                            ),
                        });
                    }
                    report.dfa = Some(dfa);
                }
                Err(limit) => {
                    report.risks.push(RiskDiagnostic {
                        code: "analysis_limit".to_owned(),
                        severity: "medium".to_owned(),
                        explanation: limit.clone(),
                    });
                    report.analysis_limit = Some(limit);
                }
            }
        }
        Err(limit) => {
            report.risks.push(RiskDiagnostic {
                code: "analysis_limit".to_owned(),
                severity: "medium".to_owned(),
                explanation: limit.clone(),
            });
            report.analysis_limit = Some(limit);
        }
    }
    report
}
