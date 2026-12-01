use serde_json::{Map, Value};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq)]
pub struct PlanNode {
    pub operator: String,
    pub relation: Option<String>,
    pub cost: Option<f64>,
    pub attributes: Map<String, Value>,
    pub children: Vec<PlanNode>,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub max_depth: usize,
    pub max_nodes: usize,
    pub volatile_fields: BTreeSet<String>,
    pub cost_delta_threshold: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self { max_depth: 128, max_nodes: 100_000, volatile_fields: ["actual_time", "actual_rows", "actual_loops", "plan_id", "query_id"].into_iter().map(str::to_owned).collect(), cost_delta_threshold: 0.0 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic { pub kind: String, pub path: String, pub before: Value, pub after: Value }

pub fn parse(input: &str, options: &Options) -> Result<PlanNode, String> {
    let value: Value = serde_json::from_str(input).map_err(|e| format!("invalid JSON: {e}"))?;
    let root = value.get("Plan").unwrap_or(&value);
    let mut count = 0;
    parse_node(root, options, 0, &mut count)
}

fn parse_node(value: &Value, options: &Options, depth: usize, count: &mut usize) -> Result<PlanNode, String> {
    if depth > options.max_depth { return Err("plan exceeds maximum depth".into()); }
    *count += 1;
    if *count > options.max_nodes { return Err("plan exceeds maximum node count".into()); }
    let object = value.as_object().ok_or("plan node must be a JSON object")?;
    let operator = object.get("operator").or_else(|| object.get("Node Type")).and_then(Value::as_str).ok_or("node requires string operator or Node Type")?.to_owned();
    let relation = object.get("relation").or_else(|| object.get("Relation Name")).and_then(Value::as_str).map(str::to_owned);
    let cost = object.get("cost").or_else(|| object.get("Total Cost")).and_then(Value::as_f64);
    let children_value = object.get("children").or_else(|| object.get("Plans"));
    let mut children = Vec::new();
    if let Some(v) = children_value {
        for child in v.as_array().ok_or("children must be an array")? { children.push(parse_node(child, options, depth + 1, count)?); }
    }
    let excluded = ["operator", "Node Type", "relation", "Relation Name", "cost", "Total Cost", "children", "Plans"];
    let attributes = object.iter().filter(|(k, _)| !excluded.contains(&k.as_str()) && !options.volatile_fields.contains(*k)).map(|(k,v)| (k.clone(),v.clone())).collect();
    Ok(PlanNode { operator, relation, cost, attributes, children })
}

fn canonical(node: &PlanNode, options: &Options) -> Value {
    let mut map = Map::new();
    map.insert("operator".into(), Value::String(node.operator.clone()));
    if let Some(r) = &node.relation { map.insert("relation".into(), Value::String(r.clone())); }
    let attrs: Map<String, Value> = node.attributes.iter().filter(|(k,_)| !options.volatile_fields.contains(*k)).map(|(k,v)| (k.clone(),v.clone())).collect();
    if !attrs.is_empty() { map.insert("attributes".into(), Value::Object(attrs)); }
    map.insert("children".into(), Value::Array(node.children.iter().map(|c| canonical(c, options)).collect()));
    Value::Object(map)
}

pub fn fingerprint(node: &PlanNode, options: &Options) -> String {
    let bytes = serde_json::to_vec(&canonical(node, options)).expect("JSON value serialization is infallible");
    let hash = bytes.iter().fold(0xcbf29ce484222325u64, |h,b| (h ^ u64::from(*b)).wrapping_mul(0x100000001b3));
    format!("fnv1a64:{hash:016x}")
}

pub fn compare(before: &PlanNode, after: &PlanNode, options: &Options) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    diff(before, after, "$", options, &mut out);
    out.sort_by(|a,b| (&a.path,&a.kind).cmp(&(&b.path,&b.kind)));
    out
}

fn diff(a: &PlanNode, b: &PlanNode, path: &str, options: &Options, out: &mut Vec<Diagnostic>) {
    if a.operator != b.operator { out.push(diag("operator_changed", path, Value::String(a.operator.clone()), Value::String(b.operator.clone()))); }
    if a.relation != b.relation {
        out.push(diag("scan_relation_changed", path, opt_value(&a.relation), opt_value(&b.relation)));
    }
    if let (Some(x),Some(y)) = (a.cost,b.cost) {
        let delta = y-x;
        if delta.abs() > options.cost_delta_threshold { out.push(diag("estimated_cost_delta", path, Value::from(x), Value::from(y))); }
    }
    if a.children.len() != b.children.len() {
        out.push(diag("join_order_changed", path, Value::from(a.children.len()), Value::from(b.children.len())));
        return;
    }
    let mut left: Vec<_> = a.children.iter().map(|n| (n.operator.as_str(),n.relation.as_deref())).collect();
    let mut right: Vec<_> = b.children.iter().map(|n| (n.operator.as_str(),n.relation.as_deref())).collect();
    left.sort(); right.sort();
    if left == right && a.children.iter().zip(&b.children).any(|(x,y)| x.operator != y.operator || x.relation != y.relation) {
        out.push(diag("join_order_changed", path, serde_json::to_value(a.children.iter().map(|x| x.relation.clone().unwrap_or_else(|| x.operator.clone())).collect::<Vec<_>>()).unwrap(), serde_json::to_value(b.children.iter().map(|x| x.relation.clone().unwrap_or_else(|| x.operator.clone())).collect::<Vec<_>>()).unwrap()));
    }
    if left == right {
        let mut remaining = vec![false; b.children.len()];
        for (x, y) in a.children.iter().zip(&b.children) {
            if x.operator == y.operator && x.relation == y.relation { continue; }
            if let Some((index, matched)) = b.children.iter().enumerate().find(|(i, candidate)| !remaining[*i] && candidate.operator == x.operator && candidate.relation == x.relation) {
                remaining[index] = true;
                diff(x, matched, &format!("{path}.children[{index}]"), options, out);
            }
        }
        return;
    }
    for (i,(x,y)) in a.children.iter().zip(&b.children).enumerate() { diff(x,y,&format!("{path}.children[{i}]"),options,out); }
}

fn opt_value(v: &Option<String>) -> Value { v.as_ref().map_or(Value::Null, |x| Value::String(x.clone())) }
fn diag(kind: &str, path: &str, before: Value, after: Value) -> Diagnostic { Diagnostic { kind: kind.into(), path: path.into(), before, after } }

#[cfg(test)]
mod tests {
    use super::*;
    fn opts() -> Options { Options::default() }
    #[test]
    fn volatile_fields_do_not_change_fingerprint() {
        let a = parse(r#"{"operator":"Seq Scan","relation":"users","cost":10,"actual_time":1.2}"#, &opts()).unwrap();
        let b = parse(r#"{"Node Type":"Seq Scan","Relation Name":"users","Total Cost":10,"actual_time":9.8}"#, &opts()).unwrap();
        assert_eq!(fingerprint(&a,&opts()), fingerprint(&b,&opts()));
    }
    #[test]
    fn attributes_scan_and_join_changes_are_reported() {
        let a = parse(r#"{"operator":"Hash Join","children":[{"operator":"Seq Scan","relation":"a"},{"operator":"Index Scan","relation":"b","cost":5}]}"#, &opts()).unwrap();
        let b = parse(r#"{"operator":"Hash Join","children":[{"operator":"Index Scan","relation":"b","cost":25},{"operator":"Seq Scan","relation":"a"}]}"#, &opts()).unwrap();
        let ds = compare(&a,&b,&opts());
        assert!(ds.iter().any(|d| d.kind == "join_order_changed"));
        assert!(ds.iter().any(|d| d.kind == "estimated_cost_delta"));
    }
    #[test]
    fn parser_enforces_node_bound() {
        let mut o=opts(); o.max_nodes=1;
        assert!(parse(r#"{"operator":"Join","children":[{"operator":"Scan"}]}"#, &o).is_err());
    }
}
