use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt;

const MAX_BYTES: usize = 1_048_576;
const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 50_000;

#[derive(Clone, Debug)]
pub struct Schema {
    root: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaError(pub String);
impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for SchemaError {}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Backward,
    Forward,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Breaking,
    Warning,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub direction: Direction,
    pub path: String,
    pub schema_path: String,
    pub message: String,
    pub action: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CompatibilityReport {
    pub backward_compatible: bool,
    pub forward_compatible: bool,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn parse_schema(input: &str) -> Result<Schema, SchemaError> {
    if input.len() > MAX_BYTES {
        return Err(SchemaError("schema exceeds 1 MiB limit".into()));
    }
    let root: Value =
        serde_json::from_str(input).map_err(|e| SchemaError(format!("invalid JSON: {e}")))?;
    let mut nodes = 0;
    validate(&root, "#", 0, &mut nodes)?;
    let mut resolved = root.clone();
    resolve(&root, &mut resolved, &mut Vec::new(), 0, &mut nodes, "#")?;
    Ok(Schema { root: resolved })
}

fn validate(v: &Value, path: &str, depth: usize, nodes: &mut usize) -> Result<(), SchemaError> {
    *nodes += 1;
    if *nodes > MAX_NODES {
        return Err(SchemaError("schema node count exceeds 50000".into()));
    }
    if depth > MAX_DEPTH {
        return Err(SchemaError("schema nesting exceeds 64 levels".into()));
    }
    if let Some(obj) = v.as_object() {
        for k in [
            "oneOf",
            "anyOf",
            "allOf",
            "not",
            "patternProperties",
            "dependencies",
            "dependentSchemas",
            "if",
            "then",
            "else",
        ] {
            if obj.contains_key(k) {
                return Err(SchemaError(format!("unsupported keyword `{k}` at {path}")));
            }
        }
        if obj.get("$ref").is_some_and(|r| !r.is_string()) {
            return Err(SchemaError(format!("$ref must be a string at {path}")));
        }
        if obj
            .get("type")
            .is_some_and(|t| !t.is_string() && !t.is_array())
        {
            return Err(SchemaError(format!(
                "type must be a string or array at {path}"
            )));
        }
        if obj
            .get("required")
            .is_some_and(|r| !r.is_array() || r.as_array().unwrap().iter().any(|x| !x.is_string()))
        {
            return Err(SchemaError(format!(
                "required must be an array of strings at {path}"
            )));
        }
        for (k, child) in obj {
            validate(child, &format!("{path}/{}", escape(k)), depth + 1, nodes)?;
        }
    } else if let Some(arr) = v.as_array() {
        for (i, child) in arr.iter().enumerate() {
            validate(child, &format!("{path}/{i}"), depth + 1, nodes)?;
        }
    }
    Ok(())
}
fn escape(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}
fn pointer(root: &Value, reference: &str) -> Option<Value> {
    let fragment = reference.strip_prefix('#')?;
    if fragment.is_empty() {
        return Some(root.clone());
    }
    if !fragment.starts_with('/') {
        return None;
    }
    let mut cur = root;
    for part in fragment[1..].split('/') {
        let decoded = part.replace("~1", "/").replace("~0", "~");
        cur = cur.get(&decoded)?;
    }
    Some(cur.clone())
}
fn resolve(
    root: &Value,
    node: &mut Value,
    stack: &mut Vec<String>,
    depth: usize,
    nodes: &mut usize,
    path: &str,
) -> Result<(), SchemaError> {
    if depth > MAX_DEPTH {
        return Err(SchemaError("reference expansion exceeds 64 levels".into()));
    }
    *nodes += 1;
    if *nodes > MAX_NODES {
        return Err(SchemaError("resolved schema exceeds 50000 nodes".into()));
    }
    if let Some(obj) = node.as_object_mut() {
        if let Some(reference) = obj.remove("$ref") {
            let reference = reference
                .as_str()
                .ok_or_else(|| SchemaError(format!("$ref must be a string at {path}")))?;
            if !reference.starts_with('#') {
                return Err(SchemaError(format!(
                    "only local JSON Pointer references are supported: `{reference}` at {path}"
                )));
            }
            if stack.contains(&reference.to_owned()) {
                return Err(SchemaError(format!("cyclic $ref `{reference}` at {path}")));
            }
            let mut target = pointer(root, reference).ok_or_else(|| {
                SchemaError(format!("unresolved local $ref `{reference}` at {path}"))
            })?;
            stack.push(reference.to_owned());
            resolve(root, &mut target, stack, depth + 1, nodes, path)?;
            stack.pop();
            let mut merged = target.as_object().cloned().unwrap_or_default();
            for (k, v) in std::mem::take(obj) {
                merged.insert(k, v);
            }
            *node = Value::Object(merged);
        }
        if let Some(obj) = node.as_object_mut() {
            for (k, v) in obj.iter_mut() {
                resolve(
                    root,
                    v,
                    stack,
                    depth + 1,
                    nodes,
                    &format!("{path}/{}", escape(k)),
                )?;
            }
        }
    } else if let Some(arr) = node.as_array_mut() {
        for (i, v) in arr.iter_mut().enumerate() {
            resolve(root, v, stack, depth + 1, nodes, &format!("{path}/{i}"))?;
        }
    }
    Ok(())
}

pub fn compare(old: &Schema, new: &Schema) -> CompatibilityReport {
    let mut out = Vec::new();
    // A new writer must be readable by old consumers (backward); old writer data
    // must be accepted by new consumers (forward).
    analyze(&new.root, &old.root, Direction::Backward, &mut out);
    analyze(&old.root, &new.root, Direction::Forward, &mut out);
    out.sort_by(|a, b| {
        (&a.direction, &a.path, &a.code, &a.schema_path).cmp(&(
            &b.direction,
            &b.path,
            &b.code,
            &b.schema_path,
        ))
    });
    out.dedup();
    let backward_compatible = !out
        .iter()
        .any(|d| d.direction == Direction::Backward && d.severity == Severity::Breaking);
    let forward_compatible = !out
        .iter()
        .any(|d| d.direction == Direction::Forward && d.severity == Severity::Breaking);
    CompatibilityReport {
        backward_compatible,
        forward_compatible,
        diagnostics: out,
    }
}
fn diag(
    out: &mut Vec<Diagnostic>,
    code: &str,
    direction: Direction,
    path: &str,
    schema_path: &str,
    message: String,
    action: &str,
) {
    out.push(Diagnostic {
        code: code.into(),
        severity: Severity::Breaking,
        direction,
        path: if path.is_empty() {
            "$".into()
        } else {
            path.into()
        },
        schema_path: schema_path.into(),
        message,
        action: action.into(),
    });
}
fn types(v: &Value) -> BTreeSet<String> {
    match v.get("type") {
        Some(Value::String(s)) => [s.clone()].into_iter().collect(),
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        None => BTreeSet::new(),
        _ => BTreeSet::new(),
    }
}
fn allows_type(schema: &Value, ty: &str) -> bool {
    let ts = types(schema);
    ts.is_empty() || ts.contains(ty) || (ty == "integer" && ts.contains("number"))
}
fn analyze(writer: &Value, reader: &Value, direction: Direction, out: &mut Vec<Diagnostic>) {
    walk(writer, reader, &direction, "", "#", out);
}
fn walk(w: &Value, r: &Value, d: &Direction, path: &str, sp: &str, out: &mut Vec<Diagnostic>) {
    let wt = types(w);
    let rt = types(r);
    if !wt.is_empty() && !rt.is_empty() && wt.iter().any(|t| !allows_type(r, t)) {
        diag(
            out,
            "TYPE_NARROWED",
            d.clone(),
            path,
            sp,
            format!("writer permits types {:?}, reader permits {:?}", wt, rt),
            "preserve the old accepted types or coordinate producer and consumer upgrades",
        );
    }
    for keyword in [
        "minimum",
        "exclusiveMinimum",
        "minLength",
        "minItems",
        "minProperties",
    ] {
        let a = w.get(keyword).and_then(Value::as_f64);
        let b = r.get(keyword).and_then(Value::as_f64);
        if b.is_some() && (a.is_none() || b > a) {
            diag(
                out,
                "LOWER_BOUND_RAISED",
                d.clone(),
                path,
                &format!("{sp}/{keyword}"),
                format!("reader adds or raises {keyword} from {a:?} to {b:?}"),
                "lower the bound or migrate values that fall below it",
            );
        }
    }
    for keyword in [
        "maximum",
        "exclusiveMaximum",
        "maxLength",
        "maxItems",
        "maxProperties",
    ] {
        let a = w.get(keyword).and_then(Value::as_f64);
        let b = r.get(keyword).and_then(Value::as_f64);
        if b.is_some() && (a.is_none() || b < a) {
            diag(
                out,
                "UPPER_BOUND_LOWERED",
                d.clone(),
                path,
                &format!("{sp}/{keyword}"),
                format!("reader adds or lowers {keyword} from {a:?} to {b:?}"),
                "raise the bound or migrate values that exceed it",
            );
        }
    }
    if let (Some(we), Some(re)) = (
        w.get("enum").and_then(Value::as_array),
        r.get("enum").and_then(Value::as_array),
    ) {
        for value in we {
            if !re.contains(value) {
                diag(
                    out,
                    "ENUM_VALUE_REMOVED",
                    d.clone(),
                    path,
                    &format!("{sp}/enum"),
                    format!("reader no longer accepts enum value {value}"),
                    "retain the value or migrate existing data and producers",
                );
            }
        }
    }
    let wp = w.get("properties").and_then(Value::as_object);
    let rp = r.get("properties").and_then(Value::as_object);
    let wr: BTreeSet<&str> = w
        .get("required")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let rr: BTreeSet<&str> = r
        .get("required")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if let (Some(wp), Some(rp)) = (wp, rp) {
        for name in &rr {
            if !wr.contains(name) {
                diag(
                    out,
                    "REQUIRED_FIELD_ADDED",
                    d.clone(),
                    &format!("{path}/{}", escape(name)),
                    &format!("{sp}/required"),
                    format!("reader requires `{name}` but old writer data may omit it"),
                    "supply a default, keep the field optional, or update old producers",
                );
            }
        }
        for (name, ws) in wp {
            if let Some(rs) = rp.get(name) {
                walk(
                    ws,
                    rs,
                    d,
                    &format!("{path}/{}", escape(name)),
                    &format!("{sp}/properties/{}", escape(name)),
                    out,
                );
            } else if r.get("additionalProperties") == Some(&Value::Bool(false)) {
                diag(
                    out,
                    "ADDITIONAL_PROPERTY_REJECTED",
                    d.clone(),
                    &format!("{path}/{}", escape(name)),
                    &format!("{sp}/additionalProperties"),
                    format!("reader rejects property `{name}` emitted by writer"),
                    "allow the property or stop producing it before deploying the reader",
                );
            }
        }
        if w.get("additionalProperties") == Some(&Value::Bool(false))
            && r.get("additionalProperties") != Some(&Value::Bool(false))
        { /* widening is safe */
        }
    }
    if let (Some(ws), Some(rs)) = (w.get("items"), r.get("items")) {
        walk(ws, rs, d, &format!("{path}/*"), &format!("{sp}/items"), out);
    }
    // A schema that newly disallows arbitrary properties rejects old instances
    // with unknown keys, even when the explicitly declared fields are unchanged.
    if r.get("additionalProperties") == Some(&Value::Bool(false))
        && w.get("additionalProperties") != Some(&Value::Bool(false))
    {
        diag(
            out,
            "ADDITIONAL_PROPERTIES_RESTRICTED",
            d.clone(),
            path,
            &format!("{sp}/additionalProperties"),
            "reader newly rejects properties not listed in its schema".into(),
            "retain additional properties or clean/migrate producer output",
        );
    }
}
