use std::collections::{BTreeMap, BTreeSet};

const MAX_TOKENS: usize = 100_000;
const MAX_DEPTH: usize = 128;
const MAX_TRAVERSAL_DEPTH: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub function: String,
    pub name: String,
    pub declaration_line: usize,
    pub declaration_column: usize,
    pub scope_depth: usize,
    pub exit_kind: String,
    pub release_line: usize,
    pub release_column: usize,
    pub order: usize,
    pub exit_id: usize,
    pub guard_like: bool,
    pub confidence: String,
    pub explanation: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub file: Option<String>,
    pub findings: Vec<Finding>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Report {
    pub fn to_json(&self) -> String {
        let mut output = String::from("{\n  \"file\": ");
        match &self.file {
            Some(file) => write_json_string(&mut output, file),
            None => output.push_str("null"),
        }
        output.push_str(",\n  \"findings\": [");
        for (index, finding) in self.findings.iter().enumerate() {
            if index > 0 {
                output.push(',');
            }
            output.push_str("\n    {");
            json_field(&mut output, "function", &finding.function, true);
            json_field(&mut output, "name", &finding.name, false);
            json_number(&mut output, "declaration_line", finding.declaration_line);
            json_number(
                &mut output,
                "declaration_column",
                finding.declaration_column,
            );
            json_number(&mut output, "scope_depth", finding.scope_depth);
            json_field(&mut output, "exit_kind", &finding.exit_kind, false);
            json_number(&mut output, "release_line", finding.release_line);
            json_number(&mut output, "release_column", finding.release_column);
            json_number(&mut output, "order", finding.order);
            json_number(&mut output, "exit_id", finding.exit_id);
            output.push_str(",\n      \"guard_like\": ");
            output.push_str(if finding.guard_like { "true" } else { "false" });
            json_field(&mut output, "confidence", &finding.confidence, false);
            json_field(&mut output, "explanation", &finding.explanation, false);
            output.push_str("\n    }");
        }
        if self.findings.is_empty() {
            output.push(']');
        } else {
            output.push('\n');
            output.push_str("  ]");
        }
        output.push_str(",\n  \"diagnostics\": [");
        for (index, diagnostic) in self.diagnostics.iter().enumerate() {
            if index > 0 {
                output.push(',');
            }
            output.push_str("\n    {");
            output.push_str("\n      \"line\": ");
            output.push_str(&diagnostic.line.to_string());
            output.push_str(",\n      \"column\": ");
            output.push_str(&diagnostic.column.to_string());
            output.push_str(",\n      \"message\": ");
            write_json_string(&mut output, &diagnostic.message);
            output.push_str("\n    }");
        }
        if self.diagnostics.is_empty() {
            output.push(']');
        } else {
            output.push('\n');
            output.push_str("  ]");
        }
        output.push_str("\n}\n");
        output
    }
}

fn json_field(output: &mut String, name: &str, value: &str, first: bool) {
    output.push_str(if first { "\n      \"" } else { ",\n      \"" });
    output.push_str(name);
    output.push_str("\": ");
    write_json_string(output, value);
}

fn json_number(output: &mut String, name: &str, value: usize) {
    output.push_str(",\n      \"");
    output.push_str(name);
    output.push_str("\": ");
    output.push_str(&value.to_string());
}

fn write_json_string(output: &mut String, value: &str) {
    output.push('"');
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character < '\u{20}' => {
                output.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => output.push(character),
        }
    }
    output.push('"');
}

#[derive(Clone, Debug)]
struct Token {
    text: String,
    line: usize,
    column: usize,
    kind: TokenKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenKind {
    Ident,
    Literal,
    Punct,
}

#[derive(Clone, Debug)]
struct Binding {
    id: usize,
    sequence: usize,
    name: String,
    line: usize,
    column: usize,
    scope_id: usize,
    scope_depth: usize,
    guard_like: bool,
    ownership_uncertain: bool,
}

#[derive(Clone, Debug)]
struct FunctionRange {
    open: usize,
    close: usize,
    name: String,
    parameters: Vec<(Vec<Token>, Vec<Token>)>,
}

struct Analyzer {
    tokens: Vec<Token>,
    matching: Vec<Option<usize>>,
    report: Report,
    next_binding_id: usize,
    next_sequence: usize,
    next_scope_id: usize,
    next_exit_id: usize,
    traversal_depth: usize,
    function_ranges: BTreeMap<usize, FunctionRange>,
}

pub fn analyze(source: &str) -> Report {
    let mut analyzer = Analyzer::new(source);
    analyzer.run();
    analyzer.report
}

impl Analyzer {
    fn new(source: &str) -> Self {
        let mut report = Report::default();
        let tokens = lex(source, &mut report.diagnostics);
        let matching = match_delimiters(&tokens, &mut report.diagnostics);
        let function_ranges = find_functions(&tokens, &matching);
        Self {
            tokens,
            matching,
            report,
            next_binding_id: 0,
            next_sequence: 0,
            next_scope_id: 0,
            next_exit_id: 0,
            traversal_depth: 0,
            function_ranges,
        }
    }

    fn run(&mut self) {
        if self.tokens.len() > MAX_TOKENS {
            self.diagnostic(1, 1, "token limit exceeded; analysis stopped".into());
            return;
        }
        let functions = self.function_ranges.values().cloned().collect::<Vec<_>>();
        for function in functions {
            let mut active = Vec::new();
            let parameter_scope = self.next_scope_id;
            self.next_scope_id += 1;
            for (pattern, type_tokens) in &function.parameters {
                if let Some(binding) =
                    self.make_binding(pattern, Some(type_tokens), None, parameter_scope, 0)
                {
                    active.push(binding);
                }
            }
            let falls_through = self.walk_block(
                function.open,
                function.close,
                &mut active,
                1,
                &function.name,
            );
            if falls_through
                && active
                    .iter()
                    .any(|binding| binding.scope_id == parameter_scope)
            {
                let close = self.tokens[function.close].clone();
                self.record_exit(
                    &active,
                    Some(parameter_scope),
                    "scope_exit",
                    &close,
                    &function.name,
                );
            }
        }
        self.report.findings.sort_by(|left, right| {
            (
                left.release_line,
                left.release_column,
                left.exit_id,
                left.order,
                left.declaration_line,
                left.declaration_column,
            )
                .cmp(&(
                    right.release_line,
                    right.release_column,
                    right.exit_id,
                    right.order,
                    right.declaration_line,
                    right.declaration_column,
                ))
        });
        self.report.diagnostics.sort_by(|left, right| {
            (left.line, left.column, &left.message).cmp(&(right.line, right.column, &right.message))
        });
        self.report.diagnostics.dedup();
    }

    fn walk_block(
        &mut self,
        open: usize,
        close: usize,
        active: &mut Vec<Binding>,
        depth: usize,
        function: &str,
    ) -> bool {
        if depth > MAX_DEPTH {
            self.token_diagnostic(open, "scope nesting limit exceeded; block skipped");
            return true;
        }
        let scope_id = self.next_scope_id;
        self.next_scope_id += 1;
        let mut index = open + 1;
        let mut falls_through = true;
        while index < close {
            if self.tokens[index].text == ";" {
                index += 1;
                continue;
            }
            if self.tokens[index].text == "#"
                && index + 1 < close
                && self.tokens[index + 1].text == "["
            {
                index = self.matching[index + 1].unwrap_or(index + 1) + 1;
                continue;
            }
            let item_fn = self.local_function_index(index, close);
            if let Some(function_range) = self.function_ranges.get(&item_fn) {
                index = function_range.close + 1;
                continue;
            }
            if self.tokens[index].text == "let" {
                let statement_end = self.statement_end(index + 1, close);
                let (pattern_end, type_start, type_end, init_start) =
                    self.local_parts(index, statement_end);
                let pattern = self.tokens[index + 1..pattern_end].to_vec();
                let type_tokens =
                    type_start.map(|start| self.tokens[start..type_end.unwrap_or(start)].to_vec());
                let init_tokens =
                    init_start.map(|start| self.tokens[start..statement_end].to_vec());
                let let_else =
                    init_start.and_then(|start| self.find_top_level(start, statement_end, "else"));
                if let Some(else_index) = let_else {
                    self.token_diagnostic(
                        else_index,
                        "let-else pattern bindings are outside the supported local-binding model",
                    );
                    if let Some(start) = init_start {
                        falls_through =
                            self.process_range(start, else_index, active, depth, function);
                    }
                    if !falls_through {
                        break;
                    }
                    if else_index + 1 < statement_end && self.tokens[else_index + 1].text == "{" {
                        let else_open = else_index + 1;
                        let else_close = self.matching[else_open].unwrap_or(else_open);
                        let mut failure_path = active.clone();
                        self.walk_block(
                            else_open,
                            else_close,
                            &mut failure_path,
                            depth + 1,
                            function,
                        );
                    }
                    index = statement_end.saturating_add(1).min(close);
                    continue;
                }
                let binding = self.make_binding(
                    &pattern,
                    type_tokens.as_deref(),
                    init_tokens.as_deref(),
                    scope_id,
                    depth,
                );
                if let Some(start) = init_start {
                    falls_through =
                        self.process_range(start, statement_end, active, depth, function);
                }
                if !falls_through {
                    break;
                }
                if let Some(binding) = binding {
                    let binding = if let Some(start) = init_start {
                        self.inherit_tracked_initializer(binding, start, statement_end, active)
                    } else {
                        binding
                    };
                    active.push(binding);
                    active.sort_by_key(|local| local.sequence);
                }
                if statement_end == close {
                    index = close;
                } else {
                    index = statement_end + 1;
                }
                continue;
            }
            if self.tokens[index].text == "if" {
                let (next, flows) = self.process_if(index, close, active, depth, function);
                index = next;
                falls_through = flows;
                if !falls_through {
                    break;
                }
                continue;
            }
            if self.tokens[index].text == "return" {
                let end = self.statement_end(index + 1, close);
                self.process_range(index + 1, end, active, depth, function);
                let return_token = self.tokens[index].clone();
                self.record_exit(active, None, "return", &return_token, function);
                falls_through = false;
                break;
            }
            if self.tokens[index].text == "{" {
                if let Some(child_close) = self.matching[index] {
                    falls_through =
                        self.walk_block(index, child_close, active, depth + 1, function);
                    index = child_close + 1;
                    if index < close && self.tokens[index].text == ";" {
                        index += 1;
                    }
                    if !falls_through {
                        break;
                    }
                    continue;
                }
            }

            let end = self.statement_end(index, close);
            falls_through = self.process_range(index, end, active, depth, function);
            if !falls_through {
                break;
            }
            if end == close {
                index = close;
            } else {
                index = end + 1;
            }
        }

        if falls_through {
            let close_token = self.tokens[close].clone();
            self.record_exit(active, Some(scope_id), "scope_exit", &close_token, function);
        }
        active.retain(|binding| binding.scope_id != scope_id);
        falls_through
    }

    fn local_parts(
        &mut self,
        let_index: usize,
        statement_end: usize,
    ) -> (usize, Option<usize>, Option<usize>, Option<usize>) {
        let mut index = let_index + 1;
        while index < statement_end
            && self.tokens[index].text != ":"
            && self.tokens[index].text != "="
        {
            if self.tokens[index].text == "(" || self.tokens[index].text == "[" {
                if let Some(close) = self.matching[index] {
                    index = close + 1;
                    continue;
                }
            }
            index += 1;
        }
        let pattern_end = index;
        let mut type_start = None;
        let mut type_end = None;
        let mut init_start = None;
        if index < statement_end && self.tokens[index].text == ":" {
            type_start = Some(index + 1);
            index += 1;
            while index < statement_end && self.tokens[index].text != "=" {
                if self.is_open(index) {
                    index = self.matching[index].unwrap_or(index) + 1;
                } else {
                    index += 1;
                }
            }
            type_end = Some(index);
        }
        if index < statement_end && self.tokens[index].text == "=" {
            init_start = Some(index + 1);
        }
        (pattern_end, type_start, type_end, init_start)
    }

    fn make_binding(
        &mut self,
        pattern: &[Token],
        type_tokens: Option<&[Token]>,
        init_tokens: Option<&[Token]>,
        scope_id: usize,
        depth: usize,
    ) -> Option<Binding> {
        let identifiers = pattern
            .iter()
            .enumerate()
            .filter(|(index, token)| {
                token.kind == TokenKind::Ident
                    && token.text != "mut"
                    && token.text != "ref"
                    && (*index == 0 || pattern[*index - 1].text != "'")
            })
            .map(|(_, token)| token)
            .collect::<Vec<_>>();
        if pattern.len() == 1 && pattern[0].text == "_" {
            self.diagnostic(
                pattern[0].line,
                pattern[0].column,
                "underscore pattern does not bind a local; any temporary release is not modeled"
                    .into(),
            );
            return None;
        }
        let supported = identifiers.len() == 1
            && pattern.iter().all(|token| {
                token.kind == TokenKind::Ident
                    || token.text == "mut"
                    || token.text == "ref"
                    || token.text == "&"
                    || token.text == "&&"
                    || token.text == "'"
            });
        if !supported {
            if let Some(token) = pattern.first() {
                self.diagnostic(
                    token.line,
                    token.column,
                    "destructuring or complex binding pattern has unknown individual drop order"
                        .into(),
                );
            }
            return None;
        }
        let name_token = identifiers[0];
        let type_text = type_tokens
            .map(|tokens| {
                tokens
                    .iter()
                    .map(|token| token.text.as_str())
                    .collect::<String>()
            })
            .unwrap_or_default();
        let init_text = init_tokens
            .map(|tokens| {
                tokens
                    .iter()
                    .map(|token| token.text.as_str())
                    .collect::<String>()
            })
            .unwrap_or_default();
        let hint = format!("{} {} {}", name_token.text, type_text, init_text).to_lowercase();
        let guard_like = [
            "guard",
            "lock",
            "mutex",
            "rwlock",
            "read",
            "write",
            "borrow",
            "transaction",
            "permit",
            "lease",
            "handle",
            "connection",
        ]
        .iter()
        .any(|word| hint.contains(word));
        let binding = Binding {
            id: self.next_binding_id,
            sequence: self.next_sequence,
            name: name_token.text.clone(),
            line: name_token.line,
            column: name_token.column,
            scope_id,
            scope_depth: depth,
            guard_like,
            ownership_uncertain: false,
        };
        self.next_binding_id += 1;
        self.next_sequence += 1;
        Some(binding)
    }

    fn process_if(
        &mut self,
        start: usize,
        end: usize,
        active: &mut Vec<Binding>,
        depth: usize,
        function: &str,
    ) -> (usize, bool) {
        if !self.enter_traversal(start) {
            return (end, true);
        }
        let result = self.process_if_inner(start, end, active, depth, function);
        self.leave_traversal();
        result
    }

    fn process_if_inner(
        &mut self,
        start: usize,
        end: usize,
        active: &mut Vec<Binding>,
        depth: usize,
        function: &str,
    ) -> (usize, bool) {
        let line = self.tokens[start].line;
        let column = self.tokens[start].column;
        let Some(open) = self.header_body(start + 1, end) else {
            self.diagnostic(line, column, "if expression has no analyzable block".into());
            return (start + 1, true);
        };
        let base_before_condition = active.clone();
        let mut condition_state = base_before_condition.clone();
        let condition_falls =
            self.process_range(start + 1, open, &mut condition_state, depth, function);
        if !condition_falls {
            return (self.matching[open].unwrap_or(open) + 1, false);
        }
        let conditional_drop = self.has_short_circuit_drop(start + 1, open);
        if conditional_drop {
            self.merge_branches(
                active,
                &[base_before_condition.clone(), condition_state.clone()],
                &base_before_condition,
                line,
                column,
            );
        } else {
            *active = condition_state;
        }
        if self.tokens[start + 1..open]
            .iter()
            .any(|token| token.text == "let")
        {
            self.diagnostic(
                line,
                column,
                "if-let pattern bindings are outside the supported local-binding model".into(),
            );
        }
        let close = self.matching[open].unwrap_or(open);
        let base = active.clone();
        let mut branches = Vec::new();
        let mut branch = base.clone();
        let branch_falls = self.walk_block(open, close, &mut branch, depth + 1, function);
        if branch_falls {
            branches.push(branch);
        }
        let mut next = close + 1;
        if next < end && self.tokens[next].text == "else" {
            next += 1;
            if next < end && self.tokens[next].text == "if" {
                let mut else_state = base.clone();
                let (else_end, else_falls) =
                    self.process_if(next, end, &mut else_state, depth, function);
                if else_falls {
                    branches.push(else_state);
                }
                next = else_end;
            } else if next < end && self.tokens[next].text == "{" {
                if let Some(else_close) = self.matching[next] {
                    let mut else_state = base.clone();
                    if self.walk_block(next, else_close, &mut else_state, depth + 1, function) {
                        branches.push(else_state);
                    }
                    next = else_close + 1;
                }
            }
        } else {
            branches.push(base.clone());
        }
        self.merge_branches(active, &branches, &base, line, column);
        (next, !branches.is_empty())
    }

    fn merge_branches(
        &mut self,
        active: &mut Vec<Binding>,
        branches: &[Vec<Binding>],
        base: &[Binding],
        line: usize,
        column: usize,
    ) {
        if branches.is_empty() {
            return;
        }
        let branch_ids = branches
            .iter()
            .map(|branch| {
                branch
                    .iter()
                    .map(|binding| binding.id)
                    .collect::<BTreeSet<_>>()
            })
            .collect::<Vec<_>>();
        let conditional_change = base.iter().any(|binding| {
            branch_ids.iter().any(|ids| ids.contains(&binding.id))
                && branch_ids.iter().any(|ids| !ids.contains(&binding.id))
        });
        if conditional_change {
            self.diagnostic(
                line,
                column,
                "a conditional branch changes whether a tracked resource remains live; subsequent ordering is conservative".into(),
            );
        }
        let mut merged = BTreeMap::new();
        for branch in branches {
            for binding in branch {
                merged.entry(binding.id).or_insert_with(|| binding.clone());
            }
        }
        *active = merged.into_values().collect();
        active.sort_by_key(|binding| binding.sequence);
    }

    fn process_range(
        &mut self,
        start: usize,
        end: usize,
        active: &mut Vec<Binding>,
        depth: usize,
        function: &str,
    ) -> bool {
        if !self.enter_traversal(start) {
            return true;
        }
        let falls_through = self.process_range_inner(start, end, active, depth, function);
        self.leave_traversal();
        falls_through
    }

    fn process_range_inner(
        &mut self,
        start: usize,
        end: usize,
        active: &mut Vec<Binding>,
        depth: usize,
        function: &str,
    ) -> bool {
        let mut index = start;
        while index < end {
            let text = self.tokens[index].text.clone();
            if self.closure_start(index, start, end) {
                let body_start = self.closure_body_start(index, end);
                self.token_diagnostic(
                    index,
                    "closure body is skipped because its return and capture lifetimes differ",
                );
                index = self.closure_end(body_start, end);
                continue;
            }
            if text == "if" {
                let (next, falls) = self.process_if(index, end, active, depth, function);
                if !falls {
                    return false;
                }
                index = next;
                continue;
            }
            if text == "return" {
                let return_end = self.statement_end(index + 1, end);
                self.remove_returned_local(index + 1, return_end, active);
                self.process_range(index + 1, return_end, active, depth, function);
                let return_token = self.tokens[index].clone();
                self.record_exit(active, None, "return", &return_token, function);
                return false;
            }
            if text == "?" {
                let try_token = self.tokens[index].clone();
                self.record_exit(active, None, "try_return", &try_token, function);
                index += 1;
                continue;
            }
            if text == "await" {
                self.token_diagnostic(
                    index,
                    "async suspension and cancellation drops are not modeled",
                );
            }
            if text == "async" && index + 1 < end && self.tokens[index + 1].text != "fn" {
                self.token_diagnostic(
                    index,
                    "async block and future cancellation drops are not modeled",
                );
            }
            if text == "match" {
                let (next, falls) = self.process_match(index, end, active, depth, function);
                if !falls {
                    return false;
                }
                index = next;
                continue;
            }
            if matches!(text.as_str(), "loop" | "while" | "for") {
                let (next, falls) = self.process_loop(index, end, active, depth, function);
                if !falls {
                    return false;
                }
                index = next;
                continue;
            }
            if text == "!" && index + 1 < end && self.is_open(index + 1) {
                let close = self.matching[index + 1].unwrap_or(index + 1);
                self.token_diagnostic(index, "macro invocation is not expanded or analyzed");
                index = close + 1;
                continue;
            }
            if self.is_drop_call(index, end) {
                let open = index + 1;
                let close = self.matching[open].unwrap_or(open);
                let argument = &self.tokens[open + 1..close];
                let drop_token = self.tokens[index].clone();
                let name = if argument.len() == 1 && argument[0].kind == TokenKind::Ident {
                    Some(argument[0].text.clone())
                } else {
                    None
                };
                if let Some(name) = name {
                    if let Some(binding_index) =
                        active.iter().rposition(|binding| binding.name == name)
                    {
                        let binding = active.remove(binding_index);
                        self.record_single_exit(&binding, "explicit_drop", &drop_token, function);
                    } else {
                        self.diagnostic(
                            drop_token.line,
                            drop_token.column,
                            format!(
                                "explicit drop argument `{name}` is not a tracked local binding"
                            ),
                        );
                    }
                } else {
                    self.diagnostic(
                        drop_token.line,
                        drop_token.column,
                        "explicit drop argument is not a single tracked local name".into(),
                    );
                    self.process_range(open + 1, close, active, depth, function);
                }
                index = close + 1;
                continue;
            }
            if self.tokens[index].kind == TokenKind::Ident
                && index + 1 < end
                && self.tokens[index + 1].text == "!"
            {
                let after_bang = index + 2;
                if after_bang < end && self.is_open(after_bang) {
                    let close = self.matching[after_bang].unwrap_or(after_bang);
                    self.token_diagnostic(index, "macro invocation is not expanded or analyzed");
                    index = close + 1;
                    continue;
                }
            }
            self.note_potential_move(index, active);
            if self.is_open(index) {
                let close = self.matching[index].unwrap_or(index);
                if self.tokens[index].text == "{" {
                    if self.is_closure_body(index) {
                        self.token_diagnostic(index, "closure body is skipped because its return and capture lifetimes differ");
                    } else if self.looks_like_struct_literal(index) {
                        self.token_diagnostic(
                            index,
                            "struct literal fields are outside the supported block traversal",
                        );
                    } else {
                        let falls = self.walk_block(index, close, active, depth + 1, function);
                        if !falls {
                            return false;
                        }
                    }
                } else {
                    let falls = self.process_range(index + 1, close, active, depth, function);
                    if !falls {
                        return false;
                    }
                }
                index = close + 1;
                continue;
            }
            index += 1;
        }
        true
    }

    fn process_loop(
        &mut self,
        start: usize,
        end: usize,
        active: &mut Vec<Binding>,
        depth: usize,
        function: &str,
    ) -> (usize, bool) {
        let Some(open) = self.header_body(start + 1, end) else {
            return (start + 1, true);
        };
        if self.tokens[start].text == "for"
            || self.tokens[start + 1..open]
                .iter()
                .any(|token| token.text == "let")
        {
            self.diagnostic(
                self.tokens[start].line,
                self.tokens[start].column,
                "loop pattern bindings are not modeled as ordinary local declarations".into(),
            );
        }
        let close = self.matching[open].unwrap_or(open);
        self.diagnostic(
            self.tokens[start].line,
            self.tokens[start].column,
            "loop body is traversed once; iteration-dependent releases are approximate".into(),
        );
        let base = active.clone();
        let mut after_header = base.clone();
        if !self.process_range(start + 1, open, &mut after_header, depth, function) {
            return (close + 1, false);
        }
        let mut iteration = after_header.clone();
        let falls = self.walk_block(open, close, &mut iteration, depth + 1, function);
        let branches = if falls {
            vec![after_header.clone(), iteration]
        } else {
            vec![after_header.clone()]
        };
        self.merge_branches(
            active,
            &branches,
            &base,
            self.tokens[start].line,
            self.tokens[start].column,
        );
        (close + 1, true)
    }

    fn process_match(
        &mut self,
        start: usize,
        end: usize,
        active: &mut Vec<Binding>,
        depth: usize,
        function: &str,
    ) -> (usize, bool) {
        let Some(open) = self.header_body(start + 1, end) else {
            self.token_diagnostic(start, "match expression body cannot be located");
            return (start + 1, true);
        };
        self.diagnostic(
            self.tokens[start].line,
            self.tokens[start].column,
            "match-arm pattern bindings are not modeled as ordinary local declarations".into(),
        );
        let close = self.matching[open].unwrap_or(open);
        if !self.process_range(start + 1, open, active, depth, function) {
            return (close + 1, false);
        }
        let base = active.clone();
        let mut branches = Vec::new();
        let mut arm_start = open + 1;
        while arm_start < close {
            let arrow = self.find_top_level(arm_start, close, "=>");
            let Some(arrow) = arrow else {
                self.diagnostic(
                    self.tokens[start].line,
                    self.tokens[start].column,
                    "match arm could not be parsed by the bounded traversal".into(),
                );
                break;
            };
            let arm_end = self.find_top_level(arrow + 1, close, ",").unwrap_or(close);
            let mut arm_state = base.clone();
            let arm_flow = if arrow + 1 < arm_end && self.tokens[arrow + 1].text == "{" {
                let arm_close = self.matching[arrow + 1].unwrap_or(arrow + 1);
                self.walk_block(arrow + 1, arm_close, &mut arm_state, depth + 1, function)
            } else {
                self.process_range(arrow + 1, arm_end, &mut arm_state, depth, function)
            };
            if arm_flow {
                branches.push(arm_state);
            }
            arm_start = (arm_end + 1).min(close);
        }
        self.merge_branches(
            active,
            &branches,
            &base,
            self.tokens[start].line,
            self.tokens[start].column,
        );
        (close + 1, !branches.is_empty())
    }

    fn find_top_level(&self, start: usize, end: usize, sought: &str) -> Option<usize> {
        let mut index = start;
        while index < end {
            if self.tokens[index].text == sought {
                return Some(index);
            }
            if self.is_open(index) {
                index = self.matching[index].unwrap_or(index) + 1;
            } else {
                index += 1;
            }
        }
        None
    }

    fn local_function_index(&self, start: usize, end: usize) -> usize {
        let mut index = start;
        while index < end && index < start + 8 {
            if self.tokens[index].text == "fn" {
                return index;
            }
            if !matches!(
                self.tokens[index].text.as_str(),
                "pub" | "(" | ")" | "async" | "unsafe" | "const" | "extern"
            ) && self.tokens[index].kind != TokenKind::Literal
            {
                break;
            }
            if self.tokens[index].text == "(" {
                index = self.matching[index].unwrap_or(index);
            }
            index += 1;
        }
        start
    }

    fn inherit_tracked_initializer(
        &mut self,
        mut binding: Binding,
        start: usize,
        end: usize,
        active: &[Binding],
    ) -> Binding {
        if end == start + 1 && self.tokens[start].kind == TokenKind::Ident {
            if let Some(source) = active
                .iter()
                .rev()
                .find(|candidate| candidate.name == self.tokens[start].text)
            {
                binding.guard_like |= source.guard_like;
                binding.ownership_uncertain = source.guard_like;
                if source.guard_like {
                    let token = self.tokens[start].clone();
                    self.diagnostic(
                        token.line,
                        token.column,
                        format!(
                            "use of guard-like binding `{}` may move or borrow it; ownership transfer is not modeled",
                            source.name
                        ),
                    );
                }
            }
        }
        binding
    }

    fn remove_returned_local(&self, start: usize, end: usize, active: &mut Vec<Binding>) {
        if end == start + 1 && self.tokens[start].kind == TokenKind::Ident {
            if let Some(binding_index) = active
                .iter()
                .rposition(|binding| binding.name == self.tokens[start].text)
            {
                active.remove(binding_index);
            }
        }
    }

    fn note_potential_move(&mut self, index: usize, active: &mut [Binding]) {
        let token = &self.tokens[index];
        if token.kind != TokenKind::Ident
            || index > 0 && matches!(self.tokens[index - 1].text.as_str(), "&" | "." | "::")
            || index + 1 < self.tokens.len() && self.tokens[index + 1].text == "!"
        {
            return;
        }
        let Some(binding) = active
            .iter_mut()
            .rev()
            .find(|binding| binding.name == token.text && binding.guard_like)
        else {
            return;
        };
        if binding.ownership_uncertain {
            return;
        }
        binding.ownership_uncertain = true;
        self.diagnostic(
            token.line,
            token.column,
            format!(
                "use of guard-like binding `{}` may move or borrow it; ownership transfer is not modeled",
                binding.name
            ),
        );
    }

    fn closure_start(&self, index: usize, range_start: usize, end: usize) -> bool {
        if self.tokens[index].text == "||" {
            return index == range_start
                || index > range_start
                    && matches!(
                        self.tokens[index - 1].text.as_str(),
                        "=" | "(" | "," | "=>" | "move" | ":"
                    );
        }
        if self.tokens[index].text != "|" {
            return false;
        }
        let mut cursor = index + 1;
        while cursor < end {
            if self.tokens[cursor].text == "|" {
                return true;
            }
            if matches!(self.tokens[cursor].text.as_str(), ";" | "=>") {
                return false;
            }
            if self.is_open(cursor) {
                cursor = self.matching[cursor].unwrap_or(cursor) + 1;
            } else {
                cursor += 1;
            }
        }
        false
    }

    fn closure_body_start(&self, start: usize, end: usize) -> usize {
        if self.tokens[start].text == "||" {
            return start + 1;
        }
        let mut cursor = start + 1;
        while cursor < end && self.tokens[cursor].text != "|" {
            if self.is_open(cursor) {
                cursor = self.matching[cursor].unwrap_or(cursor) + 1;
            } else {
                cursor += 1;
            }
        }
        cursor + 1
    }

    fn closure_end(&self, body_start: usize, end: usize) -> usize {
        if body_start < end && self.tokens[body_start].text == "{" {
            return self.matching[body_start].unwrap_or(body_start) + 1;
        }
        let mut cursor = body_start;
        while cursor < end {
            if matches!(self.tokens[cursor].text.as_str(), "," | ";") {
                break;
            }
            if self.is_open(cursor) {
                cursor = self.matching[cursor].unwrap_or(cursor) + 1;
            } else {
                cursor += 1;
            }
        }
        cursor.max(body_start)
    }

    fn has_short_circuit_drop(&self, start: usize, end: usize) -> bool {
        let has_short_circuit = self.tokens[start..end]
            .iter()
            .any(|token| matches!(token.text.as_str(), "&&" | "||"));
        has_short_circuit && (start..end).any(|index| self.is_drop_call(index, end))
    }

    fn header_body(&self, start: usize, end: usize) -> Option<usize> {
        let mut index = start;
        while index < end {
            if self.tokens[index].text == "{" {
                let close = self.matching[index].unwrap_or(index);
                let next = close + 1;
                if next < end
                    && matches!(
                        self.tokens[next].text.as_str(),
                        "{" | "=" | "?" | "." | "&&" | "||" | "==" | "!=" | ")"
                    )
                {
                    index = next;
                    continue;
                }
                return Some(index);
            }
            if self.tokens[index].text == ";" {
                return None;
            }
            if self.tokens[index].text == "(" || self.tokens[index].text == "[" {
                index = self.matching[index].unwrap_or(index) + 1;
            } else {
                index += 1;
            }
        }
        None
    }

    fn statement_end(&self, start: usize, block_end: usize) -> usize {
        let mut index = start;
        while index < block_end {
            if self.tokens[index].text == ";" {
                return index;
            }
            if self.is_open(index) {
                index = self.matching[index].unwrap_or(index) + 1;
            } else {
                index += 1;
            }
        }
        block_end
    }

    fn is_open(&self, index: usize) -> bool {
        matches!(self.tokens[index].text.as_str(), "{" | "(" | "[")
    }

    fn is_drop_call(&self, index: usize, end: usize) -> bool {
        self.tokens[index].text == "drop"
            && self.tokens[index].kind == TokenKind::Ident
            && index + 1 < end
            && self.tokens[index + 1].text == "("
            && self.matching[index + 1].is_some()
    }

    fn is_closure_body(&self, open: usize) -> bool {
        open > 0 && matches!(self.tokens[open - 1].text.as_str(), "|" | "||")
    }

    fn looks_like_struct_literal(&self, open: usize) -> bool {
        if open == 0 {
            return false;
        }
        matches!(
            self.tokens[open - 1].kind,
            TokenKind::Ident | TokenKind::Literal
        ) && !matches!(
            self.tokens[open - 1].text.as_str(),
            "else" | "unsafe" | "async" | "try" | "const" | "move" | "loop"
        )
    }

    fn record_exit(
        &mut self,
        active: &[Binding],
        scope_id: Option<usize>,
        kind: &str,
        location: &Token,
        function: &str,
    ) {
        let mut exiting = active
            .iter()
            .filter(|binding| scope_id.is_none_or(|id| binding.scope_id == id))
            .cloned()
            .collect::<Vec<_>>();
        exiting.sort_by_key(|binding| std::cmp::Reverse(binding.sequence));
        let exit_id = self.next_exit_id;
        self.next_exit_id += 1;
        for (order, binding) in exiting.iter().enumerate() {
            let relationship = if binding.guard_like {
                "name, type, or initializer suggests a guard or resource wrapper"
            } else {
                "binding order is known, while destructor behavior is not inferred"
            };
            let explanation = match kind {
                "return" => format!(
                    "early return releases active locals in reverse declaration order; {relationship}"
                ),
                "try_return" => format!(
                    "the `?` operator may return early and releases active locals in reverse declaration order; {relationship}"
                ),
                _ => format!(
                    "scope exit releases locals in reverse declaration order; {relationship}"
                ),
            };
            self.report.findings.push(Finding {
                function: function.to_owned(),
                name: binding.name.clone(),
                declaration_line: binding.line,
                declaration_column: binding.column,
                scope_depth: binding.scope_depth,
                exit_kind: kind.to_owned(),
                release_line: location.line,
                release_column: location.column,
                order,
                exit_id,
                guard_like: binding.guard_like,
                confidence: if binding.guard_like { "medium" } else { "high" }.into(),
                explanation,
            });
        }
    }

    fn record_single_exit(
        &mut self,
        binding: &Binding,
        kind: &str,
        location: &Token,
        function: &str,
    ) {
        let exit_id = self.next_exit_id;
        self.next_exit_id += 1;
        self.report.findings.push(Finding {
            function: function.to_owned(),
            name: binding.name.clone(),
            declaration_line: binding.line,
            declaration_column: binding.column,
            scope_depth: binding.scope_depth,
            exit_kind: kind.to_owned(),
            release_line: location.line,
            release_column: location.column,
            order: 0,
            exit_id,
            guard_like: binding.guard_like,
            confidence: if binding.guard_like { "medium" } else { "high" }.into(),
            explanation: "explicit drop removes this binding from later implicit scope-exit order"
                .into(),
        });
    }

    fn diagnostic(&mut self, line: usize, column: usize, message: String) {
        self.report.diagnostics.push(Diagnostic {
            line,
            column,
            message,
        });
    }

    fn token_diagnostic(&mut self, index: usize, message: &str) {
        let token = &self.tokens[index];
        self.diagnostic(token.line, token.column, message.to_owned());
    }

    fn enter_traversal(&mut self, index: usize) -> bool {
        if self.traversal_depth >= MAX_TRAVERSAL_DEPTH {
            if index < self.tokens.len() {
                self.token_diagnostic(
                    index,
                    "expression traversal nesting limit exceeded; region skipped",
                );
            }
            return false;
        }
        self.traversal_depth += 1;
        true
    }

    fn leave_traversal(&mut self) {
        self.traversal_depth -= 1;
    }
}

fn find_functions(tokens: &[Token], matching: &[Option<usize>]) -> BTreeMap<usize, FunctionRange> {
    let mut functions = BTreeMap::new();
    let mut index = 0;
    while index + 1 < tokens.len() {
        if tokens[index].text == "#" && tokens[index + 1].text == "[" {
            index = matching[index + 1].unwrap_or(index + 1) + 1;
            continue;
        }
        if tokens[index].text == "macro_rules"
            && index + 3 < tokens.len()
            && tokens[index + 1].text == "!"
            && matches!(tokens[index + 3].text.as_str(), "{" | "(" | "[")
        {
            index = matching[index + 3].unwrap_or(index + 3) + 1;
            continue;
        }
        if tokens[index].text == "!"
            && index + 1 < tokens.len()
            && matches!(tokens[index + 1].text.as_str(), "{" | "(" | "[")
        {
            index = matching[index + 1].unwrap_or(index + 1) + 1;
            continue;
        }
        if tokens[index + 1].text == "!"
            && index + 2 < tokens.len()
            && matches!(tokens[index + 2].text.as_str(), "{" | "(" | "[")
        {
            index = matching[index + 2].unwrap_or(index + 2) + 1;
            continue;
        }
        if tokens[index].text != "fn" || tokens[index].kind != TokenKind::Ident {
            index += 1;
            continue;
        }
        let name = tokens[index + 1].text.clone();
        let mut cursor = index + 2;
        let mut body = None;
        while cursor < tokens.len() {
            match tokens[cursor].text.as_str() {
                ";" => break,
                "{" => {
                    body = matching[cursor].map(|close| (cursor, close));
                    break;
                }
                "(" | "[" => {
                    cursor = matching[cursor].unwrap_or(cursor) + 1;
                }
                _ => cursor += 1,
            }
        }
        if let Some((open, close)) = body {
            functions.insert(
                index,
                FunctionRange {
                    open,
                    close,
                    name,
                    parameters: function_parameters(tokens, matching, index, open),
                },
            );
        }
        index += 1;
    }
    functions
}

fn function_parameters(
    tokens: &[Token],
    matching: &[Option<usize>],
    function_index: usize,
    body_open: usize,
) -> Vec<(Vec<Token>, Vec<Token>)> {
    let mut cursor = function_index + 2;
    let mut generic_depth = 0usize;
    let mut parameter_open = None;
    while cursor < body_open {
        match tokens[cursor].text.as_str() {
            "<" => generic_depth += 1,
            ">" if generic_depth > 0 => generic_depth -= 1,
            "(" if generic_depth == 0 => {
                parameter_open = Some(cursor);
                break;
            }
            "(" | "[" => cursor = matching[cursor].unwrap_or(cursor),
            _ => {}
        }
        cursor += 1;
    }
    let Some(open) = parameter_open else {
        return Vec::new();
    };
    let close = matching[open].unwrap_or(open);
    let mut parameters = Vec::new();
    let mut start = open + 1;
    let mut index = start;
    let mut type_depth = 0usize;
    while index <= close {
        if index < close && tokens[index].text == "<" {
            type_depth += 1;
        } else if index < close && tokens[index].text == ">" && type_depth > 0 {
            type_depth -= 1;
        }
        if index == close || (tokens[index].text == "," && type_depth == 0) {
            let colon = (start..index).find(|&part| tokens[part].text == ":");
            if let Some(colon) = colon {
                parameters.push((
                    tokens[start..colon].to_vec(),
                    tokens[colon + 1..index].to_vec(),
                ));
            } else if start < index {
                parameters.push((tokens[start..index].to_vec(), Vec::new()));
            }
            start = index + 1;
            index += 1;
            continue;
        }
        if matches!(tokens[index].text.as_str(), "(" | "[" | "{") {
            index = matching[index].unwrap_or(index);
        }
        index += 1;
    }
    parameters
}

fn match_delimiters(tokens: &[Token], diagnostics: &mut Vec<Diagnostic>) -> Vec<Option<usize>> {
    let mut matching = vec![None; tokens.len()];
    let mut stack: Vec<(usize, &str)> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        match token.text.as_str() {
            "{" | "(" | "[" => stack.push((index, token.text.as_str())),
            "}" | ")" | "]" => {
                let expected = match token.text.as_str() {
                    "}" => "{",
                    ")" => "(",
                    _ => "[",
                };
                if let Some((open, actual)) = stack.pop() {
                    if actual == expected {
                        matching[open] = Some(index);
                        matching[index] = Some(open);
                    } else {
                        diagnostics.push(Diagnostic {
                            line: token.line,
                            column: token.column,
                            message: "mismatched delimiter; enclosing syntax may be skipped".into(),
                        });
                    }
                } else {
                    diagnostics.push(Diagnostic {
                        line: token.line,
                        column: token.column,
                        message: "unmatched closing delimiter".into(),
                    });
                }
            }
            _ => {}
        }
    }
    for (open, _) in stack {
        let token = &tokens[open];
        diagnostics.push(Diagnostic {
            line: token.line,
            column: token.column,
            message: "unclosed delimiter; enclosing syntax may be skipped".into(),
        });
    }
    matching
}

fn lex(source: &str, diagnostics: &mut Vec<Diagnostic>) -> Vec<Token> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    let mut line = 1;
    let mut column = 1;
    while index < bytes.len() {
        if tokens.len() > MAX_TOKENS {
            break;
        }
        let start = index;
        let start_line = line;
        let start_column = column;
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            let end = index + char_width(source, index);
            update_position(source, index, end, &mut line, &mut column);
            index = end;
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            let end = source[index..]
                .find('\n')
                .map(|offset| index + offset)
                .unwrap_or(bytes.len());
            update_position(source, index, end, &mut line, &mut column);
            index = end;
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
            let mut depth = 1usize;
            index += 2;
            while index < bytes.len() && depth > 0 {
                if bytes.get(index..index + 2) == Some(b"/*") {
                    depth += 1;
                    index += 2;
                } else if bytes.get(index..index + 2) == Some(b"*/") {
                    depth -= 1;
                    index += 2;
                } else {
                    index += char_width(source, index);
                }
            }
            update_position(source, start, index, &mut line, &mut column);
            if depth != 0 {
                diagnostics.push(Diagnostic {
                    line: start_line,
                    column: start_column,
                    message: "unterminated block comment".into(),
                });
            }
            continue;
        }
        if let Some(end) = raw_string_end(bytes, index) {
            update_position(source, index, end, &mut line, &mut column);
            index = end;
            tokens.push(Token {
                text: source[start..end].to_owned(),
                line: start_line,
                column: start_column,
                kind: TokenKind::Literal,
            });
            continue;
        }
        if byte == b'r' && bytes.get(index + 1) == Some(&b'#') {
            let mut end = index + 2;
            if bytes.get(end).is_some_and(|next| is_ident_start(*next)) {
                end += 1;
                while end < bytes.len() && is_ident_continue(bytes[end]) {
                    end += 1;
                }
                update_position(source, start, end, &mut line, &mut column);
                index = end;
                tokens.push(Token {
                    text: source[start..end].to_owned(),
                    line: start_line,
                    column: start_column,
                    kind: TokenKind::Ident,
                });
                continue;
            }
        }
        if byte == b'"' || (byte == b'b' && bytes.get(index + 1) == Some(&b'"')) {
            let quote = if byte == b'b' { index + 1 } else { index };
            let end = quoted_end(bytes, quote, b'"').unwrap_or(bytes.len());
            update_position(source, index, end, &mut line, &mut column);
            index = end;
            if end == bytes.len() && bytes.last() != Some(&b'"') {
                diagnostics.push(Diagnostic {
                    line: start_line,
                    column: start_column,
                    message: "unterminated string literal".into(),
                });
            }
            tokens.push(Token {
                text: source[start..end].to_owned(),
                line: start_line,
                column: start_column,
                kind: TokenKind::Literal,
            });
            continue;
        }
        if byte == b'\'' {
            if let Some(end) = char_literal_end(source, index) {
                update_position(source, index, end, &mut line, &mut column);
                index = end;
                tokens.push(Token {
                    text: source[start..end].to_owned(),
                    line: start_line,
                    column: start_column,
                    kind: TokenKind::Literal,
                });
                continue;
            }
        }
        if is_ident_start(byte) {
            index += 1;
            while index < bytes.len() && is_ident_continue(bytes[index]) {
                index += 1;
            }
            update_position(source, start, index, &mut line, &mut column);
            tokens.push(Token {
                text: source[start..index].to_owned(),
                line: start_line,
                column: start_column,
                kind: TokenKind::Ident,
            });
            continue;
        }
        if byte.is_ascii_digit() {
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'_' | b'.'))
            {
                index += 1;
            }
            update_position(source, start, index, &mut line, &mut column);
            tokens.push(Token {
                text: source[start..index].to_owned(),
                line: start_line,
                column: start_column,
                kind: TokenKind::Literal,
            });
            continue;
        }
        let punct_len = [
            b"::".as_slice(),
            b"=>",
            b"->",
            b"||",
            b"&&",
            b"..",
            b"==",
            b"!=",
            b"<=",
            b">=",
            b"+=",
            b"-=",
            b"*=",
            b"/=",
        ]
        .iter()
        .find(|punct| bytes.get(index..index + punct.len()) == Some(**punct))
        .map_or(1, |punct| punct.len());
        index += punct_len;
        update_position(source, start, index, &mut line, &mut column);
        tokens.push(Token {
            text: source[start..index].to_owned(),
            line: start_line,
            column: start_column,
            kind: TokenKind::Punct,
        });
    }
    tokens
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

fn char_width(source: &str, index: usize) -> usize {
    source[index..].chars().next().map_or(1, char::len_utf8)
}

fn update_position(source: &str, start: usize, end: usize, line: &mut usize, column: &mut usize) {
    let mut cursor = start;
    while cursor < end {
        let character = source[cursor..].chars().next().unwrap_or('\0');
        cursor += character.len_utf8();
        if character == '\n' {
            *line += 1;
            *column = 1;
        } else {
            *column += 1;
        }
    }
}

fn quoted_end(bytes: &[u8], start: usize, quote: u8) -> Option<usize> {
    let mut index = start + 1;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index = (index + 2).min(bytes.len());
        } else if bytes[index] == quote {
            return Some(index + 1);
        } else if quote == b'\'' && bytes[index] == b'\n' {
            return None;
        } else {
            index += 1;
        }
    }
    None
}

fn char_literal_end(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(start + 1) == Some(&b'\\') {
        return quoted_end(bytes, start, b'\'');
    }
    let width = char_width(source, start + 1);
    let close = start + 1 + width;
    (bytes.get(close) == Some(&b'\'')).then_some(close + 1)
}

fn raw_string_end(bytes: &[u8], start: usize) -> Option<usize> {
    let raw_start = if bytes.get(start..start + 2) == Some(b"r#") {
        start
    } else if bytes.get(start..start + 3) == Some(b"br#") {
        start + 1
    } else if bytes.get(start) == Some(&b'r') {
        start
    } else if bytes.get(start..start + 2) == Some(b"br") {
        start + 1
    } else {
        return None;
    };
    if raw_start != start && bytes.get(start) != Some(&b'b') {
        return None;
    }
    let mut cursor = raw_start + 1;
    let mut hashes = 0;
    while bytes.get(cursor) == Some(&b'#') {
        hashes += 1;
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    cursor += 1;
    while cursor < bytes.len() {
        if bytes[cursor] == b'"'
            && (0..hashes).all(|offset| bytes.get(cursor + 1 + offset) == Some(&b'#'))
        {
            return Some(cursor + 1 + hashes);
        }
        cursor += 1;
    }
    None
}
