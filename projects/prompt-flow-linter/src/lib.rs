use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_INPUT_BYTES: usize = 1_048_576;
const MAX_NODES: usize = 10_000;
const MAX_DEPTH: usize = 32;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Flow {
    #[serde(default)]
    pub sources: BTreeMap<String, Source>,
    #[serde(default)]
    pub variables: BTreeMap<String, ValueExpr>,
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub tools: Vec<ToolCall>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    #[serde(default)]
    pub line: Option<usize>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum ValueExpr {
    Literal(String),
    Object(ExprObject),
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExprObject {
    #[serde(default)]
    pub template: Option<String>,
    #[serde(default)]
    pub var: Option<String>,
    #[serde(default)]
    pub sanitize: Option<String>,
    #[serde(default)]
    pub input: Option<Box<ValueExpr>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub role: String,
    pub content: ValueExpr,
    #[serde(default)]
    pub line: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCall {
    pub name: String,
    #[serde(default)]
    pub arguments: BTreeMap<String, ValueExpr>,
    #[serde(default)]
    pub line: Option<usize>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub policy_id: String,
    pub severity: String,
    pub message: String,
    pub location: Location,
    pub path: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Location {
    pub line: usize,
    pub component: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Taint {
    source: String,
    path: Vec<String>,
}

pub fn analyze_json(input: &str) -> Result<Vec<Finding>, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(format!("input exceeds {MAX_INPUT_BYTES} byte limit"));
    }
    let flow: Flow = serde_json::from_str(input).map_err(|e| format!("invalid flow: {e}"))?;
    if flow.sources.len() + flow.variables.len() + flow.messages.len() + flow.tools.len() > MAX_NODES {
        return Err(format!("flow exceeds {MAX_NODES} node limit"));
    }
    validate_names(&flow)?;
    let mut analyzer = Analyzer { flow: &flow, variables: BTreeMap::new(), findings: Vec::new() };
    validate_references(&flow)?;
    for name in flow.variables.keys() {
        analyzer.resolve_variable(name, &mut Vec::new(), 0)?;
    }
    analyzer.analyze_messages();
    analyzer.analyze_tools();
    analyzer.findings.sort_by(|a, b| (&a.location, &a.policy_id, &a.path).cmp(&(&b.location, &b.policy_id, &b.path)));
    analyzer.findings.dedup();
    Ok(analyzer.findings)
}

fn validate_references(flow: &Flow) -> Result<(), String> {
    let mut refs = Vec::new();
    for expr in flow.variables.values() { collect_references(expr, &mut refs)?; }
    for message in &flow.messages { collect_references(&message.content, &mut refs)?; }
    for tool in &flow.tools { for expr in tool.arguments.values() { collect_references(expr, &mut refs)?; } }
    for name in refs {
        if !flow.sources.contains_key(&name) && !flow.variables.contains_key(&name) { return Err(format!("unknown variable {name:?}")); }
    }
    Ok(())
}

fn collect_references(expr: &ValueExpr, refs: &mut Vec<String>) -> Result<(), String> {
    match expr {
        ValueExpr::Literal(_) => {}
        ValueExpr::Object(o) => {
            if let Some(name) = &o.var { refs.push(name.clone()); }
            if let Some(template) = &o.template { refs.extend(interpolation_names(template)?); }
            if let Some(input) = &o.input { collect_references(input, refs)?; }
        }
    }
    Ok(())
}

fn validate_names(flow: &Flow) -> Result<(), String> {
    for (name, expr) in &flow.variables {
        validate_expr(expr, &format!("variables.{name}"))?;
    }
    for (i, message) in flow.messages.iter().enumerate() {
        if !["system", "developer", "user", "assistant"].contains(&message.role.as_str()) {
            return Err(format!("messages[{i}].role has unsupported value {:?}", message.role));
        }
        validate_expr(&message.content, &format!("messages[{i}].content"))?;
    }
    for (i, tool) in flow.tools.iter().enumerate() {
        if tool.name.is_empty() { return Err(format!("tools[{i}].name must not be empty")); }
        for (key, expr) in &tool.arguments { validate_expr(expr, &format!("tools[{i}].arguments.{key}"))?; }
    }
    Ok(())
}

fn validate_expr(expr: &ValueExpr, at: &str) -> Result<(), String> {
    if let ValueExpr::Object(o) = expr {
        let count = usize::from(o.template.is_some()) + usize::from(o.var.is_some()) + usize::from(o.sanitize.is_some());
        if o.sanitize.is_some() {
            if count != 1 || o.input.is_none() { return Err(format!("{at} sanitizer must have exactly one sanitize and an input")); }
            validate_expr(o.input.as_deref().expect("checked"), at)?;
            return Ok(());
        }
        if count != 1 || o.input.is_some() { return Err(format!("{at} must contain exactly one of template or var")); }
        if o.sanitize.as_deref().is_some_and(|s| !["quote", "escape", "allowlist"].contains(&s)) {
            return Err(format!("{at} uses unknown sanitizer (supported: quote, escape, allowlist)"));
        }
        if let Some(t) = &o.template {
            if t.matches("{{").count() > MAX_NODES { return Err(format!("{at} exceeds interpolation limit")); }
            for var in interpolation_names(t)? { if var.is_empty() { return Err(format!("{at} has empty interpolation")); } }
        }
    }
    Ok(())
}

fn interpolation_names(template: &str) -> Result<Vec<String>, String> {
    let mut result = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        rest = &rest[start + 2..];
        let Some(end) = rest.find("}}") else { return Err("unterminated {{ variable }} interpolation".into()); };
        let name = rest[..end].trim();
        if name.is_empty() { return Err("empty {{ }} interpolation".into()); }
        result.push(name.to_string());
        rest = &rest[end + 2..];
    }
    if rest.contains("}}") { return Err("unmatched }} in template".into()); }
    Ok(result)
}

struct Analyzer<'a> { flow: &'a Flow, variables: BTreeMap<String, Vec<Taint>>, findings: Vec<Finding> }

impl Analyzer<'_> {
    fn resolve_variable(&mut self, name: &str, stack: &mut Vec<String>, depth: usize) -> Result<Vec<Taint>, String> {
        if depth > MAX_DEPTH { return Err(format!("variable expansion exceeds depth limit at {name}")); }
        if let Some(value) = self.variables.get(name) { return Ok(value.clone()); }
        if stack.iter().any(|v| v == name) { return Err(format!("variable cycle: {} -> {name}", stack.join(" -> "))); }
        let expr = self.flow.variables.get(name).ok_or_else(|| format!("unknown variable {name:?}"))?.clone();
        stack.push(name.to_string());
        let taints = self.expr_taints(&expr, stack, depth + 1)?;
        stack.pop();
        self.variables.insert(name.to_string(), taints.clone());
        Ok(taints)
    }

    fn expr_taints(&mut self, expr: &ValueExpr, stack: &mut Vec<String>, depth: usize) -> Result<Vec<Taint>, String> {
        if depth > MAX_DEPTH { return Err("expression expansion exceeds depth limit".into()); }
        match expr {
            ValueExpr::Literal(_) => Ok(Vec::new()),
            ValueExpr::Object(o) => {
                if let Some(var) = &o.var { return self.resolve_variable(var, stack, depth + 1); }
                if let Some(sanitizer) = &o.sanitize {
                    let taints = self.expr_taints(o.input.as_deref().expect("validated sanitizer input"), stack, depth + 1)?;
                    return Ok(if sanitizer == "allowlist" { Vec::new() } else { taints.into_iter().map(|mut t| { t.path.push(format!("sanitized:{sanitizer}")); t }).collect() });
                }
                self.text_taints(o.template.as_deref().unwrap_or(""), stack, depth + 1)
            }
        }
    }

    fn text_taints(&mut self, text: &str, stack: &mut Vec<String>, depth: usize) -> Result<Vec<Taint>, String> {
        let mut out = Vec::new();
        for name in interpolation_names(text)? {
            let mut values = if self.flow.sources.contains_key(&name) {
                vec![Taint { source: name.clone(), path: vec![format!("source:{name}")] }]
            } else { self.resolve_variable(&name, stack, depth + 1)? };
            for t in &mut values { t.path.push(format!("template:{name}")); }
            out.extend(values);
        }
        dedup_taints(&mut out);
        Ok(out)
    }

    fn analyze_messages(&mut self) {
        for (i, message) in self.flow.messages.iter().enumerate() {
            let component = format!("messages[{i}].content");
            let taints = self.expr_taints(&message.content, &mut Vec::new(), 0).expect("flow validated before analysis");
            if matches!(message.role.as_str(), "system" | "developer") {
                for t in taints { self.report("PFL001", "error", "untrusted data reaches privileged instructions", message.line, &component, t); }
            }
        }
    }

    fn analyze_tools(&mut self) {
        for (i, tool) in self.flow.tools.iter().enumerate() {
            for (key, expr) in &tool.arguments {
                let component = format!("tools[{i}].arguments.{key}");
                let taints = self.expr_taints(expr, &mut Vec::new(), 0).expect("flow validated before analysis");
                if ["name", "tool", "route", "recipient", "function"].contains(&key.as_str()) {
                    for t in taints { self.report("PFL002", "error", "untrusted data controls tool routing", tool.line, &component, t); }
                } else if !taints.is_empty() {
                    for t in taints { self.report("PFL003", "warning", "untrusted data reaches tool arguments", tool.line, &component, t); }
                }
            }
        }
    }

    fn report(&mut self, policy_id: &str, severity: &str, message: &str, line: Option<usize>, component: &str, mut taint: Taint) {
        taint.path.push(format!("sink:{component}"));
        self.findings.push(Finding { policy_id: policy_id.into(), severity: severity.into(), message: message.into(), location: Location { line: line.unwrap_or(1), component: component.into() }, path: taint.path });
    }
}

fn dedup_taints(taints: &mut Vec<Taint>) {
    let mut seen = BTreeSet::new();
    taints.retain(|t| seen.insert((t.source.clone(), t.path.clone())));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_indirect_flow_and_respects_sanitizers() {
        let input = r#"{"sources":{"request":{"line":2}},"variables":{"copied":{"template":"value={{request}}"},"quoted":{"sanitize":"quote","input":{"template":"{{copied}}"}}},"messages":[{"role":"system","line":9,"content":{"template":"{{copied}}"}},{"role":"developer","content":{"var":"quoted"}},{"role":"user","content":{"var":"quoted"}}]}"#;
        let findings = analyze_json(input).unwrap();
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].policy_id, "PFL001");
        assert_eq!(findings[0].path, ["source:request", "template:request", "template:copied", "sanitized:quote", "sink:messages[1].content"]);
        assert_eq!(findings[1].path, ["source:request", "template:request", "template:copied", "sink:messages[0].content"]);
    }

    #[test]
    fn reports_untrusted_routing_and_is_deterministic() {
        let input = r#"{"sources":{"choice":{}},"tools":[{"name":"invoke","line":12,"arguments":{"route":{"template":"{{choice}}"}}}] }"#;
        let first = analyze_json(input).unwrap();
        assert_eq!(first, analyze_json(input).unwrap());
        assert_eq!(first[0].policy_id, "PFL002");
        assert_eq!(first[0].location.line, 12);
    }

    #[test]
    fn safe_flow_has_no_findings_and_bad_references_fail_closed() {
        assert!(analyze_json(r#"{"sources":{"input":{}},"messages":[{"role":"user","content":{"template":"{{input}}"}}]}"#).unwrap().is_empty());
        assert!(analyze_json(r#"{"messages":[{"role":"system","content":{"template":"{{missing}}"}}]}"#).is_err());
    }
}
