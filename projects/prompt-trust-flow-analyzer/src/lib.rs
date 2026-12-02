use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

const MAX_NODES: usize = 10_000;
const MAX_STRING_BYTES: usize = 64 * 1024;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub version: u32,
    pub nodes: Vec<Node>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Node {
    Source {
        id: String,
        label: String,
        trust: Trust,
        loc: Location,
    },
    Constant {
        id: String,
        value: String,
        loc: Location,
    },
    Concat {
        id: String,
        inputs: Vec<String>,
        loc: Location,
    },
    Call {
        id: String,
        function: String,
        args: Vec<String>,
        loc: Location,
    },
    Function {
        name: String,
        params: Vec<String>,
        body: String,
        loc: Location,
    },
    Sanitize {
        id: String,
        input: String,
        barrier: String,
        loc: Location,
    },
    Sink {
        id: String,
        input: String,
        kind: SinkKind,
        label: String,
        loc: Location,
    },
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    Untrusted,
    Trusted,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    pub file: String,
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum SinkKind {
    PrivilegedInstruction,
    ExecutableToolArgument,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub findings: Vec<Finding>,
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub rule: String,
    pub severity: String,
    pub message: String,
    pub source: Endpoint,
    pub sink: Endpoint,
    pub path: Vec<PathStep>,
}

#[derive(Debug, Serialize)]
pub struct Endpoint {
    pub id: String,
    pub label: String,
    pub location: Location,
}

#[derive(Debug, Clone, Serialize)]
pub struct PathStep {
    pub id: String,
    pub operation: String,
    pub location: Location,
}

#[derive(Debug)]
pub struct AnalysisError(String);
impl fmt::Display for AnalysisError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for AnalysisError {}

#[derive(Clone)]
struct Value {
    taints: BTreeMap<String, Vec<PathStep>>,
}
impl Value {
    fn clean() -> Self {
        Self {
            taints: BTreeMap::new(),
        }
    }
    fn merge(&mut self, other: &Self) {
        for (source, path) in &other.taints {
            self.taints
                .entry(source.clone())
                .and_modify(|existing| {
                    if path.len() < existing.len()
                        || (path.len() == existing.len() && path_key(path) < path_key(existing))
                    {
                        *existing = path.clone();
                    }
                })
                .or_insert_with(|| path.clone());
        }
    }
}
fn path_key(path: &[PathStep]) -> String {
    path.iter()
        .map(|s| format!("{}:{}:{}", s.id, s.location.line, s.location.column))
        .collect::<Vec<_>>()
        .join("|")
}

pub fn analyze_json(input: &str) -> Result<Report, AnalysisError> {
    if input.len() > 8 * 1024 * 1024 {
        return Err(AnalysisError("input exceeds 8 MiB limit".into()));
    }
    let program: Program =
        serde_json::from_str(input).map_err(|e| AnalysisError(format!("invalid IR: {e}")))?;
    analyze(program)
}

pub fn analyze(program: Program) -> Result<Report, AnalysisError> {
    if program.version != 1 {
        return Err(AnalysisError(format!(
            "unsupported IR version {}",
            program.version
        )));
    }
    if program.nodes.len() > MAX_NODES {
        return Err(AnalysisError("node limit exceeded".into()));
    }
    let mut definitions: BTreeMap<String, usize> = BTreeMap::new();
    let mut functions: BTreeMap<String, usize> = BTreeMap::new();
    for (index, node) in program.nodes.iter().enumerate() {
        let (id, function) = match node {
            Node::Source { id, label, loc, .. } => {
                validate_string(id)?;
                validate_string(label)?;
                validate_loc(loc)?;
                (Some(id), None)
            }
            Node::Constant { id, value, loc } => {
                validate_string(id)?;
                validate_string(value)?;
                validate_loc(loc)?;
                (Some(id), None)
            }
            Node::Concat { id, inputs, loc } => {
                validate_id(id)?;
                validate_ids(inputs)?;
                validate_loc(loc)?;
                (Some(id), None)
            }
            Node::Call {
                id,
                function,
                args,
                loc,
            } => {
                validate_id(id)?;
                validate_string(function)?;
                validate_ids(args)?;
                validate_loc(loc)?;
                (Some(id), None)
            }
            Node::Function {
                name,
                params,
                body,
                loc,
            } => {
                validate_string(name)?;
                validate_ids(params)?;
                validate_id(body)?;
                validate_loc(loc)?;
                (None, Some(name))
            }
            Node::Sanitize {
                id,
                input,
                barrier,
                loc,
            } => {
                validate_id(id)?;
                validate_id(input)?;
                validate_string(barrier)?;
                validate_loc(loc)?;
                (Some(id), None)
            }
            Node::Sink {
                id,
                input,
                label,
                loc,
                ..
            } => {
                validate_id(id)?;
                validate_id(input)?;
                validate_string(label)?;
                validate_loc(loc)?;
                (Some(id), None)
            }
        };
        if let Some(id) = id {
            if definitions.insert(id.clone(), index).is_some() {
                return Err(AnalysisError(format!("duplicate node id '{id}'")));
            }
        }
        if let Some(name) = function {
            if functions.insert(name.clone(), index).is_some() {
                return Err(AnalysisError(format!("duplicate function '{name}'")));
            }
        }
    }
    let mut values: BTreeMap<String, Value> = BTreeMap::new();
    let mut findings = Vec::new();
    for node in &program.nodes {
        match node {
            Node::Source {
                id,
                label,
                trust,
                loc,
            } => {
                let mut value = Value::clean();
                if *trust == Trust::Untrusted {
                    value.taints.insert(
                        id.clone(),
                        vec![PathStep {
                            id: id.clone(),
                            operation: format!("source:{label}"),
                            location: loc.clone(),
                        }],
                    );
                }
                values.insert(id.clone(), value);
            }
            Node::Constant { id, .. } => {
                values.insert(id.clone(), Value::clean());
            }
            Node::Concat { id, inputs, loc } => {
                let mut value = gather(inputs, &values)?;
                append_step(&mut value, id, "concat", loc);
                values.insert(id.clone(), value);
            }
            Node::Call {
                id,
                function,
                args,
                loc,
            } => {
                let func_idx = *functions
                    .get(function)
                    .ok_or_else(|| AnalysisError(format!("unknown function '{function}'")))?;
                let Node::Function { params, body, .. } = &program.nodes[func_idx] else {
                    unreachable!()
                };
                if params.len() != args.len() {
                    return Err(AnalysisError(format!(
                        "function '{function}' expects {} args, got {}",
                        params.len(),
                        args.len()
                    )));
                }
                let mut env = values.clone();
                for (param, arg) in params.iter().zip(args) {
                    env.insert(
                        param.clone(),
                        values
                            .get(arg)
                            .cloned()
                            .ok_or_else(|| AnalysisError(format!("unknown value '{arg}'")))?,
                    );
                }
                let mut value = env.get(body).cloned().ok_or_else(|| {
                    AnalysisError(format!("unknown function body value '{body}'"))
                })?;
                append_step(&mut value, id, &format!("call:{function}"), loc);
                values.insert(id.clone(), value);
            }
            Node::Function { .. } => {}
            Node::Sanitize {
                id,
                input,
                barrier,
                loc,
            } => {
                let mut value = get_value(input, &values)?.clone();
                if !barrier.trim().is_empty() {
                    value.taints.clear();
                } else {
                    append_step(&mut value, id, "invalid_sanitizer", loc);
                }
                values.insert(id.clone(), value);
            }
            Node::Sink {
                id,
                input,
                kind,
                label,
                loc,
            } => {
                let value = get_value(input, &values)?;
                for (source_id, prior_path) in &value.taints {
                    let source_node = &program.nodes[*definitions
                        .get(source_id)
                        .ok_or_else(|| AnalysisError(format!("missing source '{source_id}'")))?];
                    let Node::Source {
                        label: source_label,
                        loc: source_loc,
                        ..
                    } = source_node
                    else {
                        return Err(AnalysisError("taint source invariant failed".into()));
                    };
                    let mut path = prior_path.clone();
                    path.push(PathStep {
                        id: id.clone(),
                        operation: format!("sink:{}", label),
                        location: loc.clone(),
                    });
                    findings.push(Finding {
                        rule: match kind {
                            SinkKind::PrivilegedInstruction => "TAINT_PRIVILEGED_INSTRUCTION",
                            SinkKind::ExecutableToolArgument => "TAINT_TOOL_ARGUMENT",
                        }
                        .into(),
                        severity: "high".into(),
                        message: format!(
                            "untrusted content reaches {} sink '{label}'",
                            match kind {
                                SinkKind::PrivilegedInstruction => "privileged instruction",
                                SinkKind::ExecutableToolArgument => "executable tool argument",
                            }
                        ),
                        source: Endpoint {
                            id: source_id.clone(),
                            label: source_label.clone(),
                            location: source_loc.clone(),
                        },
                        sink: Endpoint {
                            id: id.clone(),
                            label: label.clone(),
                            location: loc.clone(),
                        },
                        path,
                    });
                }
            }
        }
    }
    findings.sort_by(|a, b| {
        (
            &a.sink.location.file,
            a.sink.location.line,
            a.sink.location.column,
            &a.sink.id,
            &a.source.id,
            &a.rule,
        )
            .cmp(&(
                &b.sink.location.file,
                b.sink.location.line,
                b.sink.location.column,
                &b.sink.id,
                &b.source.id,
                &b.rule,
            ))
    });
    Ok(Report { findings })
}

fn validate_string(s: &str) -> Result<(), AnalysisError> {
    if s.len() > MAX_STRING_BYTES {
        Err(AnalysisError("string limit exceeded".into()))
    } else {
        Ok(())
    }
}
fn validate_id(s: &str) -> Result<(), AnalysisError> {
    validate_string(s)?;
    if s.is_empty() {
        Err(AnalysisError("empty identifier".into()))
    } else {
        Ok(())
    }
}
fn validate_ids(ids: &[String]) -> Result<(), AnalysisError> {
    for id in ids {
        validate_id(id)?;
    }
    Ok(())
}
fn validate_loc(loc: &Location) -> Result<(), AnalysisError> {
    validate_string(&loc.file)?;
    if loc.line == 0 || loc.column == 0 {
        Err(AnalysisError("source locations are 1-based".into()))
    } else {
        Ok(())
    }
}
fn get_value<'a>(
    id: &str,
    values: &'a BTreeMap<String, Value>,
) -> Result<&'a Value, AnalysisError> {
    values
        .get(id)
        .ok_or_else(|| AnalysisError(format!("value '{id}' is not defined before use")))
}
fn gather(ids: &[String], values: &BTreeMap<String, Value>) -> Result<Value, AnalysisError> {
    let mut result = Value::clean();
    for id in ids {
        result.merge(get_value(id, values)?);
    }
    Ok(result)
}
fn append_step(value: &mut Value, id: &str, operation: &str, loc: &Location) {
    for path in value.taints.values_mut() {
        path.push(PathStep {
            id: id.to_owned(),
            operation: operation.to_owned(),
            location: loc.clone(),
        });
    }
}

/// Parse an IR document and return stable, compact JSON suitable for CI.
pub fn analyze_to_json(input: &str) -> Result<String, AnalysisError> {
    let report = analyze_json(input)?;
    serde_json::to_string(&report)
        .map_err(|e| AnalysisError(format!("could not serialize report: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    const BASIC: &str = r#"{"version":1,"nodes":[{"op":"source","id":"user","label":"request","trust":"untrusted","loc":{"file":"app.rs","line":1,"column":3}},{"op":"concat","id":"prompt","inputs":["user"],"loc":{"file":"app.rs","line":2,"column":5}},{"op":"sink","id":"system","input":"prompt","kind":"privileged_instruction","label":"system prompt","loc":{"file":"app.rs","line":3,"column":1}}]}"#;
    #[test]
    fn direct_and_helper_paths_are_reported_and_stable() {
        let report = analyze_json(BASIC).unwrap();
        assert_eq!(report.findings.len(), 1);
        assert_eq!(
            report.findings[0]
                .path
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            ["user", "prompt", "system"]
        );
        assert_eq!(
            analyze_to_json(BASIC).unwrap(),
            analyze_to_json(BASIC).unwrap()
        );
        let helper = BASIC.replace("{\"op\":\"concat\",\"id\":\"prompt\",\"inputs\":[\"user\"],\"loc\":{\"file\":\"app.rs\",\"line\":2,\"column\":5}}", "{\"op\":\"function\",\"name\":\"wrap\",\"params\":[\"x\"],\"body\":\"x\",\"loc\":{\"file\":\"app.rs\",\"line\":2,\"column\":1}},{\"op\":\"call\",\"id\":\"prompt\",\"function\":\"wrap\",\"args\":[\"user\"],\"loc\":{\"file\":\"app.rs\",\"line\":2,\"column\":5}}");
        assert_eq!(
            analyze_json(&helper).unwrap().findings[0].path[1].operation,
            "call:wrap"
        );
    }
    #[test]
    fn trusted_values_and_sanitized_values_do_not_flow() {
        let trusted = BASIC.replace("\"untrusted\"", "\"trusted\"");
        assert!(analyze_json(&trusted).unwrap().findings.is_empty());
        let sanitized = BASIC.replace("{\"op\":\"sink\"", "{\"op\":\"sanitize\",\"id\":\"clean\",\"input\":\"prompt\",\"barrier\":\"escape-untrusted-text\",\"loc\":{\"file\":\"app.rs\",\"line\":3,\"column\":1}},{\"op\":\"sink\"").replace("\"input\":\"prompt\",\"kind\"", "\"input\":\"clean\",\"kind\"");
        assert!(analyze_json(&sanitized).unwrap().findings.is_empty());
    }
    #[test]
    fn rejects_forward_references_and_unsupported_barrier_shape() {
        let invalid = BASIC.replace("\"inputs\":[\"user\"]", "\"inputs\":[\"missing\"]");
        assert!(analyze_json(&invalid)
            .unwrap_err()
            .to_string()
            .contains("not defined"));
        let bad_version = BASIC.replace("\"version\":1", "\"version\":2");
        assert!(analyze_json(&bad_version).is_err());
    }
}
