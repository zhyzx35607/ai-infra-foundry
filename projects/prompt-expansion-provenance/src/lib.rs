//! Bounded prompt-template expansion with byte-accurate provenance.
//!
//! The template language intentionally has no expression evaluator. It supports
//! `{{ path | filter }}` values, `{{> template-name }}` includes, and nested
//! `{% if path %}` / `{% else %}` / `{% endif %}` blocks.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fmt;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Span {
    /// Inclusive UTF-8 byte offset.
    pub start: usize,
    /// Exclusive UTF-8 byte offset.
    pub end: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceLocation {
    pub template: String,
    /// Inclusive UTF-8 byte offset in the named template.
    pub start: usize,
    /// Exclusive UTF-8 byte offset in the named template.
    pub end: usize,
    /// One-based line number.
    pub line: usize,
    /// One-based Unicode scalar column.
    pub column: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct InputOrigin {
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// For an explicit input origin, the source range containing this value.
    /// Emitted segments narrow it to the bytes that produced that segment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
    /// Policy labels supplied alongside the input value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Segment {
    /// Half-open UTF-8 byte range in `Expansion::output`.
    pub output: Span,
    pub template: SourceLocation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<InputOrigin>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transformations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub kind: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<SourceLocation>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub details: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Expansion {
    pub output: String,
    pub segments: Vec<Segment>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Maximum number of bytes in one template.
    pub max_template_bytes: usize,
    /// Maximum combined byte size of all templates supplied to `expand`.
    pub max_total_template_bytes: usize,
    /// Maximum number of output UTF-8 bytes.
    pub max_output_bytes: usize,
    /// Maximum number of simultaneously active templates, including the entry.
    pub max_include_depth: usize,
    /// Maximum nested conditional depth.
    pub max_nesting_depth: usize,
    /// Maximum AST nodes parsed across templates.
    pub max_nodes: usize,
    /// Maximum bytes rendered from one variable before filters.
    pub max_variable_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_template_bytes: 1_048_576,
            max_total_template_bytes: 4_194_304,
            max_output_bytes: 1_048_576,
            max_include_depth: 32,
            max_nesting_depth: 64,
            max_nodes: 100_000,
            max_variable_bytes: 1_048_576,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineError {
    pub message: String,
    pub location: Option<SourceLocation>,
}

impl EngineError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            location: None,
        }
    }

    fn at(message: impl Into<String>, location: SourceLocation) -> Self {
        Self {
            message: message.into(),
            location: Some(location),
        }
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(location) = &self.location {
            write!(
                f,
                "{}:{}:{}: {}",
                location.template, location.line, location.column, self.message
            )
        } else {
            f.write_str(&self.message)
        }
    }
}

impl std::error::Error for EngineError {}

#[derive(Clone, Debug)]
enum Filter {
    Upper,
    Lower,
    Trim,
    Html,
    Json,
    Truncate(usize),
    Policy(String),
}

impl Filter {
    fn label(&self) -> String {
        match self {
            Self::Upper => "upper".into(),
            Self::Lower => "lower".into(),
            Self::Trim => "trim".into(),
            Self::Html => "html".into(),
            Self::Json => "json".into(),
            Self::Truncate(bytes) => format!("truncate({bytes})"),
            Self::Policy(label) => format!("policy({label})"),
        }
    }
}

#[derive(Clone, Debug)]
enum Node {
    Text {
        text: String,
        location: SourceLocation,
    },
    Variable {
        name: String,
        filters: Vec<Filter>,
        location: SourceLocation,
    },
    Include {
        name: String,
        location: SourceLocation,
    },
    If {
        name: String,
        negated: bool,
        then_nodes: Vec<Node>,
        else_nodes: Vec<Node>,
        location: SourceLocation,
    },
}

#[derive(Clone, Debug)]
enum Stop {
    Else(SourceLocation),
    EndIf(SourceLocation),
}

struct Parser<'a> {
    template: &'a str,
    source: &'a str,
    pos: usize,
    nesting: usize,
    nodes: usize,
    limits: Limits,
}

impl<'a> Parser<'a> {
    fn new(template: &'a str, source: &'a str, limits: Limits) -> Self {
        Self {
            template,
            source,
            pos: 0,
            nesting: 0,
            nodes: 0,
            limits,
        }
    }

    fn parse(mut self) -> Result<(Vec<Node>, usize), EngineError> {
        let (nodes, stop) = self.nodes(false)?;
        if stop.is_some() {
            return Err(EngineError::new("unexpected conditional terminator"));
        }
        Ok((nodes, self.nodes))
    }

    fn bump_node(&mut self, at: usize) -> Result<(), EngineError> {
        self.nodes = self
            .nodes
            .checked_add(1)
            .ok_or_else(|| EngineError::new("AST node count overflow"))?;
        if self.nodes > self.limits.max_nodes {
            return Err(EngineError::at(
                "template AST node limit exceeded",
                self.location(at, at),
            ));
        }
        Ok(())
    }

    fn location(&self, start: usize, end: usize) -> SourceLocation {
        let before = &self.source[..start];
        let line = before.bytes().filter(|byte| *byte == b'\n').count() + 1;
        let line_start = before.rfind('\n').map_or(0, |index| index + 1);
        let column = self.source[line_start..start].chars().count() + 1;
        SourceLocation {
            template: self.template.to_owned(),
            start,
            end,
            line,
            column,
        }
    }

    fn nodes(&mut self, allow_stop: bool) -> Result<(Vec<Node>, Option<Stop>), EngineError> {
        let mut result = Vec::new();
        while self.pos < self.source.len() {
            let rest = &self.source[self.pos..];
            let variable = rest.find("{{");
            let directive = rest.find("{%");
            let (offset, kind) = match (variable, directive) {
                (None, None) => {
                    let start = self.pos;
                    self.pos = self.source.len();
                    self.bump_node(start)?;
                    result.push(Node::Text {
                        text: self.source[start..].to_owned(),
                        location: self.location(start, self.pos),
                    });
                    break;
                }
                (Some(v), None) => (v, 0),
                (None, Some(d)) => (d, 1),
                (Some(v), Some(d)) if v < d => (v, 0),
                (Some(_), Some(d)) => (d, 1),
            };
            let token_start = self.pos + offset;
            if token_start > self.pos {
                let start = self.pos;
                self.pos = token_start;
                self.bump_node(start)?;
                result.push(Node::Text {
                    text: self.source[start..token_start].to_owned(),
                    location: self.location(start, token_start),
                });
            }

            if kind == 0 {
                let start = self.pos;
                let content_start = start + 2;
                let Some(relative_end) = self.source[content_start..].find("}}") else {
                    return Err(EngineError::at(
                        "unterminated variable or include expression",
                        self.location(start, self.source.len()),
                    ));
                };
                let end = content_start + relative_end + 2;
                let content = self.source[content_start..content_start + relative_end].trim();
                self.pos = end;
                self.bump_node(start)?;
                if let Some(include) = content.strip_prefix('>') {
                    let name = include.trim();
                    if !valid_template_name(name) {
                        return Err(EngineError::at(
                            "invalid static include name",
                            self.location(start, end),
                        ));
                    }
                    result.push(Node::Include {
                        name: name.to_owned(),
                        location: self.location(start, end),
                    });
                } else {
                    let (name, filters) = parse_variable(content)
                        .map_err(|message| EngineError::at(message, self.location(start, end)))?;
                    result.push(Node::Variable {
                        name,
                        filters,
                        location: self.location(start, end),
                    });
                }
            } else {
                let start = self.pos;
                let content_start = start + 2;
                let Some(relative_end) = self.source[content_start..].find("%}") else {
                    return Err(EngineError::at(
                        "unterminated template directive",
                        self.location(start, self.source.len()),
                    ));
                };
                let end = content_start + relative_end + 2;
                let content = self.source[content_start..content_start + relative_end].trim();
                self.pos = end;
                if content == "else" {
                    if !allow_stop {
                        return Err(EngineError::at(
                            "unexpected else directive",
                            self.location(start, end),
                        ));
                    }
                    return Ok((result, Some(Stop::Else(self.location(start, end)))));
                }
                if content == "endif" {
                    if !allow_stop {
                        return Err(EngineError::at(
                            "unexpected endif directive",
                            self.location(start, end),
                        ));
                    }
                    return Ok((result, Some(Stop::EndIf(self.location(start, end)))));
                }
                let Some(expression) = content.strip_prefix("if ") else {
                    return Err(EngineError::at(
                        "unknown template directive",
                        self.location(start, end),
                    ));
                };
                let expression = expression.trim();
                let (negated, name) = expression
                    .strip_prefix("not ")
                    .map_or((false, expression), |name| (true, name.trim()));
                if !valid_variable_name(name) {
                    return Err(EngineError::at(
                        "invalid conditional variable path",
                        self.location(start, end),
                    ));
                }
                self.bump_node(start)?;
                self.nesting += 1;
                if self.nesting > self.limits.max_nesting_depth {
                    return Err(EngineError::at(
                        "conditional nesting limit exceeded",
                        self.location(start, end),
                    ));
                }
                let (then_nodes, stop) = self.nodes(true)?;
                let mut else_nodes = Vec::new();
                let stop_location = match stop {
                    Some(Stop::Else(_)) => {
                        let (nodes, stop) = self.nodes(true)?;
                        else_nodes = nodes;
                        match stop {
                            Some(Stop::EndIf(location)) => location,
                            Some(Stop::Else(location)) => {
                                return Err(EngineError::at(
                                    "else directive cannot be repeated",
                                    location,
                                ));
                            }
                            None => {
                                return Err(EngineError::at(
                                    "missing endif directive",
                                    self.location(self.source.len(), self.source.len()),
                                ));
                            }
                        }
                    }
                    Some(Stop::EndIf(location)) => location,
                    None => {
                        return Err(EngineError::at(
                            "missing endif directive",
                            self.location(self.source.len(), self.source.len()),
                        ));
                    }
                };
                self.nesting -= 1;
                result.push(Node::If {
                    name: name.to_owned(),
                    negated,
                    then_nodes,
                    else_nodes,
                    location: self.location(start, stop_location.end),
                });
            }
        }
        Ok((result, None))
    }
}

fn valid_variable_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('.').all(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
                && chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
        })
}

fn valid_template_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && name.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        })
}

fn parse_variable(content: &str) -> Result<(String, Vec<Filter>), String> {
    let mut pieces = content.split('|').map(str::trim);
    let name = pieces.next().unwrap_or_default();
    if !valid_variable_name(name) {
        return Err("invalid variable path".into());
    }
    let mut filters = Vec::new();
    for piece in pieces {
        let filter = match piece {
            "upper" => Filter::Upper,
            "lower" => Filter::Lower,
            "trim" => Filter::Trim,
            "html" => Filter::Html,
            "json" => Filter::Json,
            _ if piece.starts_with("policy(") && piece.ends_with(')') => {
                let policy = &piece[7..piece.len() - 1];
                if policy.is_empty()
                    || !policy
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"_-.:/".contains(&byte))
                {
                    return Err("policy filter requires a non-empty label".into());
                }
                Filter::Policy(policy.to_owned())
            }
            _ if piece.starts_with("truncate(") && piece.ends_with(')') => {
                let number = &piece[9..piece.len() - 1];
                let bytes = number
                    .parse::<usize>()
                    .map_err(|_| "truncate filter requires a non-negative byte count".to_owned())?;
                Filter::Truncate(bytes)
            }
            _ => return Err(format!("unknown filter `{piece}`")),
        };
        filters.push(filter);
    }
    Ok((name.to_owned(), filters))
}

#[derive(Clone, Debug)]
struct Atom {
    text: String,
    input_span: Span,
    transformations: Vec<String>,
    annotations: Vec<String>,
}

pub fn expand(
    templates: &BTreeMap<String, String>,
    entry: &str,
    variables: &Value,
    origins: &BTreeMap<String, InputOrigin>,
    limits: Limits,
) -> Result<Expansion, EngineError> {
    if !valid_template_name(entry) {
        return Err(EngineError::new("invalid entry template name"));
    }
    let total_bytes = templates.values().try_fold(0_usize, |sum, source| {
        sum.checked_add(source.len())
            .ok_or_else(|| EngineError::new("combined template size overflow"))
    })?;
    if total_bytes > limits.max_total_template_bytes {
        return Err(EngineError::new("combined template byte limit exceeded"));
    }
    if !templates.contains_key(entry) {
        return Err(EngineError::new(format!(
            "entry template `{entry}` does not exist"
        )));
    }
    let mut state = State {
        templates,
        variables,
        origins,
        limits,
        ast: HashMap::new(),
        parsed_nodes: 0,
        active: Vec::new(),
        output: String::new(),
        segments: Vec::new(),
        diagnostics: Vec::new(),
        stopped: false,
        output_truncated: false,
    };
    for (name, source) in templates {
        if source.len() > limits.max_template_bytes {
            return Err(EngineError::new(format!(
                "template `{name}` exceeds its byte limit"
            )));
        }
    }
    state.active.push(entry.to_owned());
    state.expand_template(entry)?;
    Ok(Expansion {
        output: state.output,
        segments: state.segments,
        diagnostics: state.diagnostics,
    })
}

struct State<'a> {
    templates: &'a BTreeMap<String, String>,
    variables: &'a Value,
    origins: &'a BTreeMap<String, InputOrigin>,
    limits: Limits,
    ast: HashMap<String, Vec<Node>>,
    parsed_nodes: usize,
    active: Vec<String>,
    output: String,
    segments: Vec<Segment>,
    diagnostics: Vec<Diagnostic>,
    stopped: bool,
    output_truncated: bool,
}

impl State<'_> {
    fn parse_template(&mut self, name: &str) -> Result<Vec<Node>, EngineError> {
        if let Some(nodes) = self.ast.get(name) {
            return Ok(nodes.clone());
        }
        let source = self
            .templates
            .get(name)
            .ok_or_else(|| EngineError::new(format!("template `{name}` does not exist")))?;
        let (nodes, count) = Parser::new(name, source, self.limits).parse()?;
        self.parsed_nodes = self
            .parsed_nodes
            .checked_add(count)
            .ok_or_else(|| EngineError::new("AST node count overflow"))?;
        if self.parsed_nodes > self.limits.max_nodes {
            return Err(EngineError::new("combined AST node limit exceeded"));
        }
        self.ast.insert(name.to_owned(), nodes.clone());
        Ok(nodes)
    }

    fn expand_template(&mut self, name: &str) -> Result<(), EngineError> {
        let nodes = self.parse_template(name)?;
        self.expand_nodes(&nodes)
    }

    fn expand_nodes(&mut self, nodes: &[Node]) -> Result<(), EngineError> {
        for node in nodes {
            if self.stopped {
                break;
            }
            match node {
                Node::Text { text, location } => {
                    self.append_literal(text, location.clone());
                }
                Node::Variable {
                    name,
                    filters,
                    location,
                } => self.expand_variable(name, filters, location.clone()),
                Node::Include { name, location } => {
                    if self.active.iter().any(|active| active == name) {
                        let mut details = BTreeMap::new();
                        details.insert("cycle".into(), self.active.join(" -> ") + " -> " + name);
                        self.diagnostic(
                            "include_cycle",
                            "include cycle detected; recursive include was skipped",
                            Some(location.clone()),
                            details,
                        );
                        continue;
                    }
                    if self.active.len() >= self.limits.max_include_depth {
                        self.diagnostic(
                            "include_depth_exceeded",
                            "include depth limit reached; include was skipped",
                            Some(location.clone()),
                            BTreeMap::new(),
                        );
                        continue;
                    }
                    if !self.templates.contains_key(name) {
                        let mut details = BTreeMap::new();
                        details.insert("name".into(), name.clone());
                        self.diagnostic(
                            "unresolved_include",
                            "included template does not exist",
                            Some(location.clone()),
                            details,
                        );
                        continue;
                    }
                    self.active.push(name.clone());
                    let result = self.expand_template(name);
                    self.active.pop();
                    result?;
                }
                Node::If {
                    name,
                    negated,
                    then_nodes,
                    else_nodes,
                    location,
                } => match resolve_value(self.variables, name) {
                    None => {
                        let mut details = BTreeMap::new();
                        details.insert("variable".into(), name.clone());
                        self.diagnostic(
                            "unresolved_branch",
                            "conditional value is missing; neither branch was emitted",
                            Some(location.clone()),
                            details,
                        );
                    }
                    Some((value, _)) => {
                        let condition = truthy(value) ^ *negated;
                        self.expand_nodes(if condition { then_nodes } else { else_nodes })?;
                    }
                },
            }
        }
        Ok(())
    }

    fn expand_variable(&mut self, name: &str, filters: &[Filter], location: SourceLocation) {
        let Some((value, pointer)) = resolve_value(self.variables, name) else {
            let mut details = BTreeMap::new();
            details.insert("variable".into(), name.to_owned());
            self.diagnostic(
                "missing_variable",
                "template variable is missing",
                Some(location),
                details,
            );
            return;
        };
        let rendered = value_to_string(value);
        let mut origin = self.origins.get(name).cloned().unwrap_or(InputOrigin {
            source: "variables".into(),
            pointer: Some(pointer),
            span: None,
            annotations: Vec::new(),
        });
        let base_offset = origin.span.map_or(0, |span| span.start);
        if let Some(span) = origin.span {
            let required_end = base_offset.checked_add(rendered.len());
            if span.end < span.start || required_end.is_none_or(|end| span.end < end) {
                let mut details = BTreeMap::new();
                details.insert("variable".into(), name.to_owned());
                details.insert(
                    "origin_span".into(),
                    format!("{}..{}", span.start, span.end),
                );
                details.insert("required_value_bytes".into(), rendered.len().to_string());
                self.diagnostic(
                    "invalid_input_origin",
                    "explicit input origin range does not cover the rendered value",
                    Some(location),
                    details,
                );
                return;
            }
        }
        let mut atoms: Vec<Atom> = rendered
            .char_indices()
            .map(|(start, ch)| Atom {
                text: ch.to_string(),
                input_span: Span {
                    start: base_offset + start,
                    end: base_offset + start + ch.len_utf8(),
                },
                transformations: Vec::new(),
                annotations: origin.annotations.clone(),
            })
            .collect();
        if rendered.len() > self.limits.max_variable_bytes {
            let allowed = self.limits.max_variable_bytes;
            let mut retained = Vec::new();
            let mut used = 0;
            for atom in atoms {
                if used + atom.text.len() > allowed {
                    break;
                }
                used += atom.text.len();
                retained.push(atom);
            }
            self.truncation_diagnostic(
                &location,
                "variable_limit",
                rendered.len(),
                used,
                base_offset + used,
                base_offset + rendered.len(),
            );
            atoms = retained;
        }

        for filter in filters {
            let label = filter.label();
            match filter {
                Filter::Upper | Filter::Lower => {
                    for atom in &mut atoms {
                        atom.text = if matches!(filter, Filter::Upper) {
                            atom.text.to_uppercase()
                        } else {
                            atom.text.to_lowercase()
                        };
                        atom.transformations.push(label.clone());
                    }
                }
                Filter::Trim => {
                    let start = atoms
                        .iter()
                        .position(|atom| !atom.text.chars().all(char::is_whitespace));
                    let end = atoms
                        .iter()
                        .rposition(|atom| !atom.text.chars().all(char::is_whitespace));
                    atoms = match (start, end) {
                        (Some(first), Some(last)) if first <= last => atoms[first..=last].to_vec(),
                        _ => Vec::new(),
                    };
                    for atom in &mut atoms {
                        atom.transformations.push(label.clone());
                    }
                }
                Filter::Html | Filter::Json => {
                    let before = atoms.iter().map(|atom| atom.text.len()).sum::<usize>();
                    for atom in &mut atoms {
                        atom.text = if matches!(filter, Filter::Html) {
                            html_escape(&atom.text)
                        } else {
                            json_escape_content(&atom.text)
                        };
                        atom.transformations.push(label.clone());
                    }
                    let after = atoms.iter().map(|atom| atom.text.len()).sum::<usize>();
                    if before != after {
                        let mut details = BTreeMap::new();
                        details.insert("filter".into(), label);
                        details.insert("input_bytes".into(), before.to_string());
                        details.insert("output_bytes".into(), after.to_string());
                        self.diagnostic(
                            "escaping",
                            "escaping filter changed the rendered value",
                            Some(location.clone()),
                            details,
                        );
                    }
                }
                Filter::Truncate(max_bytes) => {
                    let original_bytes = atoms_bytes(&atoms);
                    let source_end = atoms.last().map_or(base_offset, |atom| atom.input_span.end);
                    let mut used = 0;
                    let mut retained = Vec::new();
                    let mut omitted_start = None;
                    for mut atom in atoms {
                        if used + atom.text.len() > *max_bytes {
                            omitted_start = Some(atom.input_span.start);
                            break;
                        }
                        used += atom.text.len();
                        atom.transformations.push(label.clone());
                        retained.push(atom);
                    }
                    if used < original_bytes {
                        self.truncation_diagnostic(
                            &location,
                            "filter_limit",
                            *max_bytes,
                            used,
                            omitted_start.unwrap_or(source_end),
                            source_end,
                        );
                    }
                    atoms = retained;
                }
                Filter::Policy(policy) => {
                    for atom in &mut atoms {
                        if !atom.annotations.contains(policy) {
                            atom.annotations.push(policy.clone());
                        }
                    }
                    let mut details = BTreeMap::new();
                    details.insert("policy".into(), policy.clone());
                    self.diagnostic(
                        "policy_annotation",
                        "policy annotation was applied to emitted variable content",
                        Some(location.clone()),
                        details,
                    );
                }
            }
        }
        for atom in atoms {
            origin.span = Some(atom.input_span);
            if !self.append_atom(
                &atom.text,
                location.clone(),
                Some(origin.clone()),
                atom.transformations,
                atom.annotations,
            ) {
                break;
            }
        }
    }

    fn append_literal(&mut self, text: &str, location: SourceLocation) {
        let remaining = self
            .limits
            .max_output_bytes
            .saturating_sub(self.output.len());
        if text.len() <= remaining {
            let output_start = self.output.len();
            self.output.push_str(text);
            if !text.is_empty() {
                self.segments.push(Segment {
                    output: Span {
                        start: output_start,
                        end: self.output.len(),
                    },
                    template: location,
                    input: None,
                    transformations: Vec::new(),
                    annotations: Vec::new(),
                });
            }
            return;
        }
        let mut prefix_len = remaining.min(text.len());
        while !text.is_char_boundary(prefix_len) {
            prefix_len -= 1;
        }
        let output_start = self.output.len();
        self.output.push_str(&text[..prefix_len]);
        if prefix_len > 0 {
            let mut prefix_location = location.clone();
            prefix_location.end = prefix_location.start + prefix_len;
            self.segments.push(Segment {
                output: Span {
                    start: output_start,
                    end: self.output.len(),
                },
                template: prefix_location,
                input: None,
                transformations: Vec::new(),
                annotations: Vec::new(),
            });
        }
        self.output_truncated = true;
        self.stopped = true;
        let mut details = BTreeMap::new();
        details.insert("reason".into(), "output_limit".into());
        details.insert(
            "limit_bytes".into(),
            self.limits.max_output_bytes.to_string(),
        );
        details.insert("emitted_bytes".into(), self.output.len().to_string());
        details.insert(
            "omitted_template_bytes".into(),
            format!("{}..{}", location.start + prefix_len, location.end),
        );
        self.diagnostic(
            "truncated",
            "output byte limit reached; remaining template output was omitted",
            Some(location),
            details,
        );
    }

    fn append_atom(
        &mut self,
        text: &str,
        template: SourceLocation,
        input: Option<InputOrigin>,
        transformations: Vec<String>,
        annotations: Vec<String>,
    ) -> bool {
        if text.is_empty() {
            return true;
        }
        let remaining = self
            .limits
            .max_output_bytes
            .saturating_sub(self.output.len());
        if text.len() > remaining {
            if !self.output_truncated {
                let mut details = BTreeMap::new();
                details.insert("reason".into(), "output_limit".into());
                details.insert(
                    "limit_bytes".into(),
                    self.limits.max_output_bytes.to_string(),
                );
                details.insert("emitted_bytes".into(), self.output.len().to_string());
                if let Some(origin) = &input {
                    if let Some(span) = origin.span {
                        details.insert(
                            "omitted_input_bytes".into(),
                            format!("{}..{}", span.start, span.end),
                        );
                    }
                }
                self.diagnostic(
                    "truncated",
                    "output byte limit reached; remaining output was omitted",
                    Some(template),
                    details,
                );
                self.output_truncated = true;
            }
            self.stopped = true;
            return false;
        }
        let start = self.output.len();
        self.output.push_str(text);
        self.segments.push(Segment {
            output: Span {
                start,
                end: self.output.len(),
            },
            template,
            input,
            transformations,
            annotations,
        });
        true
    }

    fn truncation_diagnostic(
        &mut self,
        location: &SourceLocation,
        reason: &str,
        requested: usize,
        emitted: usize,
        omitted_start: usize,
        omitted_end: usize,
    ) {
        let mut details = BTreeMap::new();
        details.insert("reason".into(), reason.into());
        details.insert("requested_bytes".into(), requested.to_string());
        details.insert("emitted_bytes".into(), emitted.to_string());
        details.insert(
            "omitted_input_bytes".into(),
            format!("{omitted_start}..{omitted_end}"),
        );
        self.diagnostic(
            "truncated",
            "variable value was truncated at a UTF-8 character boundary",
            Some(location.clone()),
            details,
        );
    }

    fn diagnostic(
        &mut self,
        kind: &str,
        message: &str,
        template: Option<SourceLocation>,
        details: BTreeMap<String, String>,
    ) {
        self.diagnostics.push(Diagnostic {
            kind: kind.into(),
            message: message.into(),
            template,
            details,
        });
    }
}

fn atoms_bytes(atoms: &[Atom]) -> usize {
    atoms.iter().map(|atom| atom.text.len()).sum()
}

fn resolve_value<'a>(root: &'a Value, path: &str) -> Option<(&'a Value, String)> {
    let mut pointer = String::new();
    let mut current = root;
    for part in path.split('.') {
        current = current.as_object()?.get(part)?;
        pointer.push('/');
        pointer.push_str(&part.replace('~', "~0").replace('/', "~1"));
    }
    Some((current, pointer))
}

fn value_to_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        _ => serde_json::to_string(value).expect("serde_json values always serialize"),
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

fn html_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        escaped.push_str(match ch {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' => "&quot;",
            '\'' => "&#39;",
            _ => {
                escaped.push(ch);
                continue;
            }
        });
    }
    escaped
}

fn json_escape_content(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\u{08}' => escaped.push_str("\\b"),
            '\u{0c}' => escaped.push_str("\\f"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            ch if ch.is_control() => {
                use std::fmt::Write;
                write!(escaped, "\\u{:04x}", ch as u32).expect("write to string");
            }
            ch => escaped.push(ch),
        }
    }
    escaped
}
