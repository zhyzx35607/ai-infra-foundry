//! Bounded schema parsing and directional reader/writer compatibility.
//!
//! The accepted JSON shape is the familiar Avro subset: primitive names, arrays
//! of union branches, and objects with `type: record|enum`, `fields`, `symbols`,
//! optional `default`, and `aliases`.

use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt;

const MAX_BYTES: usize = 1_048_576;
const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 100_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Schema {
    pub root: Type,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    Null,
    Boolean,
    Int,
    Long,
    Float,
    Double,
    String,
    Bytes,
    Record {
        name: String,
        aliases: Vec<String>,
        fields: Vec<Field>,
    },
    Enum {
        name: String,
        aliases: Vec<String>,
        symbols: Vec<String>,
        default: Option<String>,
    },
    Union(Vec<Type>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    pub aliases: Vec<String>,
    pub schema: Type,
    pub default: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaError {
    pub message: String,
}
impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for SchemaError {}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct MigrationStep {
    pub action: String,
    pub path: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CompatibilityReport {
    pub compatible: bool,
    pub diagnostics: Vec<Diagnostic>,
    pub migration_plan: Vec<MigrationStep>,
}

// Derive imported locally to keep the public API concise.
use serde::Serialize;

pub fn parse_schema(input: &str) -> Result<Schema, SchemaError> {
    if input.len() > MAX_BYTES {
        return Err(err("schema exceeds 1 MiB limit"));
    }
    let value: Value =
        serde_json::from_str(input).map_err(|e| err(&format!("invalid JSON: {e}")))?;
    let mut budget = MAX_NODES;
    Ok(Schema {
        root: parse_type(&value, 0, &mut budget)?,
    })
}

fn err(message: &str) -> SchemaError {
    SchemaError {
        message: message.to_owned(),
    }
}
fn parse_type(v: &Value, depth: usize, budget: &mut usize) -> Result<Type, SchemaError> {
    if depth > MAX_DEPTH {
        return Err(err("schema nesting exceeds 64 levels"));
    }
    if *budget == 0 {
        return Err(err("schema node count exceeds 100000"));
    }
    *budget -= 1;
    if let Some(items) = v.as_array() {
        if items.is_empty() {
            return Err(err("union must contain at least one branch"));
        }
        let mut branches = Vec::with_capacity(items.len());
        for item in items {
            branches.push(parse_type(item, depth + 1, budget)?);
        }
        return Ok(Type::Union(branches));
    }
    if let Some(s) = v.as_str() {
        return primitive(s).ok_or_else(|| err(&format!("unknown primitive type `{s}`")));
    }
    let obj = v
        .as_object()
        .ok_or_else(|| err("schema node must be a type string, union array, or object"))?;
    let raw_type = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| err("schema object requires string `type`"))?;
    match raw_type {
        "record" => {
            let name = required_string(obj.get("name"), "record name")?;
            let aliases = parse_strings(obj.get("aliases"), "record aliases")?;
            validate_aliases(&aliases, "record")?;
            let vals = obj
                .get("fields")
                .and_then(Value::as_array)
                .ok_or_else(|| err("record requires fields array"))?;
            let mut fields = Vec::with_capacity(vals.len());
            let mut names = BTreeSet::new();
            for f in vals {
                let fo = f
                    .as_object()
                    .ok_or_else(|| err("record field must be an object"))?;
                let fname = required_string(fo.get("name"), "field name")?;
                if !names.insert(fname.clone()) {
                    return Err(err(&format!("duplicate field `{fname}`")));
                }
                let field_aliases = parse_strings(fo.get("aliases"), "field aliases")?;
                validate_aliases(&field_aliases, "field")?;
                let schema = parse_type(
                    fo.get("type").ok_or_else(|| err("field requires type"))?,
                    depth + 1,
                    budget,
                )?;
                fields.push(Field {
                    name: fname,
                    aliases: field_aliases,
                    schema,
                    default: fo.get("default").cloned(),
                });
            }
            Ok(Type::Record {
                name,
                aliases,
                fields,
            })
        }
        "enum" => {
            let name = required_string(obj.get("name"), "enum name")?;
            let aliases = parse_strings(obj.get("aliases"), "enum aliases")?;
            validate_aliases(&aliases, "enum")?;
            let vals = obj
                .get("symbols")
                .and_then(Value::as_array)
                .ok_or_else(|| err("enum requires symbols array"))?;
            let mut symbols = Vec::with_capacity(vals.len());
            let mut seen = BTreeSet::new();
            for val in vals {
                let sym = val
                    .as_str()
                    .ok_or_else(|| err("enum symbols must be strings"))?
                    .to_owned();
                if !seen.insert(sym.clone()) {
                    return Err(err(&format!("duplicate enum symbol `{sym}`")));
                }
                symbols.push(sym);
            }
            if symbols.is_empty() {
                return Err(err("enum must contain at least one symbol"));
            }
            let default = obj
                .get("default")
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| err("enum default must be a string"))
                })
                .transpose()?;
            if default.as_ref().is_some_and(|value| !seen.contains(value)) {
                return Err(err("enum default must name a declared symbol"));
            }
            Ok(Type::Enum {
                name,
                aliases,
                symbols,
                default,
            })
        }
        other => {
            let prim = primitive(other)
                .ok_or_else(|| err(&format!("unsupported schema type `{other}`")))?;
            if let Some(logical) = obj.get("logicalType").and_then(Value::as_str) {
                let _ = logical;
            }
            Ok(prim)
        }
    }
}
fn primitive(s: &str) -> Option<Type> {
    Some(match s {
        "null" => Type::Null,
        "boolean" => Type::Boolean,
        "int" => Type::Int,
        "long" => Type::Long,
        "float" => Type::Float,
        "double" => Type::Double,
        "string" => Type::String,
        "bytes" => Type::Bytes,
        _ => return None,
    })
}
fn required_string(v: Option<&Value>, label: &str) -> Result<String, SchemaError> {
    v.and_then(Value::as_str)
        .filter(|x| !x.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| err(&format!("{label} must be a non-empty string")))
}
fn parse_strings(v: Option<&Value>, label: &str) -> Result<Vec<String>, SchemaError> {
    match v {
        None => Ok(vec![]),
        Some(x) => x
            .as_array()
            .ok_or_else(|| err(&format!("{label} must be an array")))?
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| err(&format!("{label} must contain strings")))
            })
            .collect(),
    }
}
fn validate_aliases(aliases: &[String], label: &str) -> Result<(), SchemaError> {
    let unique: BTreeSet<_> = aliases.iter().collect();
    if unique.len() != aliases.len() {
        return Err(err(&format!("duplicate {label} alias")));
    }
    Ok(())
}

/// Check whether values written with `writer` can be consumed by `reader`.
pub fn compare(writer: &Schema, reader: &Schema) -> CompatibilityReport {
    let mut state = Check {
        diagnostics: Vec::new(),
        migration_plan: Vec::new(),
    };
    check_type(&writer.root, &reader.root, "$", &mut state);
    state
        .diagnostics
        .sort_by(|a, b| (&a.path, &a.code, &a.message).cmp(&(&b.path, &b.code, &b.message)));
    state.diagnostics.dedup();
    state
        .migration_plan
        .sort_by(|a, b| (&a.path, &a.action, &a.detail).cmp(&(&b.path, &b.action, &b.detail)));
    state.migration_plan.dedup();
    CompatibilityReport {
        compatible: state.diagnostics.is_empty(),
        diagnostics: state.diagnostics,
        migration_plan: state.migration_plan,
    }
}
struct Check {
    diagnostics: Vec<Diagnostic>,
    migration_plan: Vec<MigrationStep>,
}
fn issue(s: &mut Check, code: &str, path: &str, msg: impl Into<String>) {
    s.diagnostics.push(Diagnostic {
        code: code.into(),
        path: path.into(),
        message: msg.into(),
    });
}
fn step(s: &mut Check, action: &str, path: &str, detail: impl Into<String>) {
    s.migration_plan.push(MigrationStep {
        action: action.into(),
        path: path.into(),
        detail: detail.into(),
    });
}
fn check_type(w: &Type, r: &Type, path: &str, s: &mut Check) {
    if let Type::Union(ws) = w {
        for (i, branch) in ws.iter().enumerate() {
            let before = s.diagnostics.len();
            check_type(branch, r, path, s);
            if s.diagnostics.len() > before {
                for d in &mut s.diagnostics[before..] {
                    d.code = "WRITER_BRANCH_UNREADABLE".into();
                    d.message = format!("writer union branch {i}: {}", d.message);
                }
            }
        }
        return;
    }
    if let Type::Union(rs) = r {
        // A reader union accepts a writer value when at least one branch can
        // resolve it. Evaluate branches in isolation so an early, superficially
        // similar branch (for example an enum with fewer symbols) cannot mask
        // a later valid branch.
        let mut best: Option<Check> = None;
        for branch in rs {
            if !type_pair_possible(w, branch) {
                continue;
            }
            let mut candidate = Check {
                diagnostics: Vec::new(),
                migration_plan: Vec::new(),
            };
            check_type(w, branch, path, &mut candidate);
            if candidate.diagnostics.is_empty() {
                s.migration_plan.extend(candidate.migration_plan);
                return;
            }
            if best
                .as_ref()
                .is_none_or(|old| candidate.diagnostics.len() < old.diagnostics.len())
            {
                best = Some(candidate);
            }
        }
        if let Some(candidate) = best {
            s.diagnostics.extend(candidate.diagnostics);
            s.migration_plan.extend(candidate.migration_plan);
        } else {
            issue(
                s,
                "TYPE_MISMATCH",
                path,
                "writer type has no matching reader union branch",
            );
        }
        return;
    }
    match (w, r) {
        (
            Type::Record {
                name: wn,
                aliases: wa,
                fields: wf,
            },
            Type::Record {
                name: rn,
                aliases: ra,
                fields: rf,
            },
        ) => {
            if wn != rn && !wa.contains(rn) && !ra.contains(wn) {
                step(
                    s,
                    "coordinate_deploy",
                    path,
                    format!("record name changed from {wn} to {rn}; verify name resolution"),
                );
            }
            for rfld in rf {
                let p = format!("{path}.{}", rfld.name);
                if let Some(wfld) = wf.iter().find(|f| {
                    f.name == rfld.name
                        || f.aliases.contains(&rfld.name)
                        || rfld.aliases.contains(&f.name)
                }) {
                    check_type(&wfld.schema, &rfld.schema, &p, s);
                } else if rfld.default.is_some() {
                    step(
                        s,
                        "apply_reader_default",
                        &p,
                        "new reader field has a default",
                    );
                } else if nullable(&rfld.schema) {
                    step(s, "supply_null", &p, "new reader field is optional");
                } else {
                    issue(
                        s,
                        "READER_FIELD_REQUIRED",
                        &p,
                        "reader requires a field absent from the writer and has no default",
                    );
                    step(
                        s,
                        "coordinate_deploy",
                        &p,
                        "writer must add this required field or reader must provide a default",
                    );
                }
            }
            for wfld in wf {
                if !rf.iter().any(|f| {
                    f.name == wfld.name
                        || f.aliases.contains(&wfld.name)
                        || wfld.aliases.contains(&f.name)
                }) {
                    step(
                        s,
                        "drop_unread_field",
                        &format!("{path}.{}", wfld.name),
                        "reader ignores a field written by this version",
                    );
                }
            }
        }
        (
            Type::Enum {
                name: wn,
                aliases: wa,
                symbols: ws,
                ..
            },
            Type::Enum {
                name: rn,
                aliases: ra,
                symbols: rs,
                default: rd,
            },
        ) => {
            if wn != rn && !wa.contains(rn) && !ra.contains(wn) {
                issue(
                    s,
                    "ENUM_NAME_MISMATCH",
                    path,
                    format!("enum name `{wn}` does not resolve to `{rn}`"),
                );
            }
            for sym in ws {
                if !rs.contains(sym) {
                    if let Some(default) = rd {
                        step(
                            s,
                            "map_enum_default",
                            path,
                            format!("reader maps unknown writer symbol `{sym}` to `{default}`"),
                        );
                    } else {
                        issue(
                            s,
                            "ENUM_SYMBOL_UNREADABLE",
                            path,
                            format!("writer may emit `{sym}`, which reader does not recognize"),
                        );
                    }
                }
            }
            for sym in rs {
                if !ws.contains(sym) {
                    step(
                        s,
                        "accept_new_enum_symbol",
                        path,
                        format!("reader adds symbol `{sym}`; old writers cannot emit it"),
                    );
                }
            }
        }
        (Type::Int, Type::Long)
        | (Type::Int, Type::Float)
        | (Type::Int, Type::Double)
        | (Type::Long, Type::Float)
        | (Type::Long, Type::Double)
        | (Type::Float, Type::Double) => step(
            s,
            "widen_numeric",
            path,
            "reader widens writer numeric values",
        ),
        (a, b) if std::mem::discriminant(a) == std::mem::discriminant(b) => {}
        _ => issue(
            s,
            "TYPE_MISMATCH",
            path,
            format!(
                "writer type {} is not readable as {}",
                type_name(w),
                type_name(r)
            ),
        ),
    }
}
fn type_pair_possible(w: &Type, r: &Type) -> bool {
    match (w, r) {
        (Type::Int, Type::Long | Type::Float | Type::Double)
        | (Type::Long, Type::Float | Type::Double)
        | (Type::Float, Type::Double) => true,
        (a, b) => std::mem::discriminant(a) == std::mem::discriminant(b),
    }
}
fn nullable(t: &Type) -> bool {
    match t {
        Type::Null => true,
        Type::Union(v) => v.iter().any(nullable),
        _ => false,
    }
}
fn type_name(t: &Type) -> &'static str {
    match t {
        Type::Null => "null",
        Type::Boolean => "boolean",
        Type::Int => "int",
        Type::Long => "long",
        Type::Float => "float",
        Type::Double => "double",
        Type::String => "string",
        Type::Bytes => "bytes",
        Type::Record { .. } => "record",
        Type::Enum { .. } => "enum",
        Type::Union(_) => "union",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolves_additions_defaults_aliases_and_enum_breakage_directionally() {
        let old=parse_schema(r#"{"type":"record","name":"E","fields":[{"name":"id","type":"int"},{"name":"state","type":{"type":"enum","name":"State","symbols":["A","B"]}}]}"#).unwrap();
        let new=parse_schema(r#"{"type":"record","name":"E","fields":[{"name":"key","aliases":["id"],"type":"long"},{"name":"state","type":{"type":"enum","name":"State","symbols":["A"]}},{"name":"extra","type":"string","default":"x"}]}"#).unwrap();
        assert!(!compare(&old, &new).compatible); // B may still be written.
        assert!(!compare(&new, &old).compatible); // reverse direction narrows long back to int.
    }
    #[test]
    fn required_reader_field_is_breaking_but_default_is_safe() {
        let w = parse_schema(r#"{"type":"record","name":"R","fields":[]}"#).unwrap();
        let r =
            parse_schema(r#"{"type":"record","name":"R","fields":[{"name":"x","type":"int"}]}"#)
                .unwrap();
        assert_eq!(compare(&w, &r).diagnostics[0].code, "READER_FIELD_REQUIRED");
    }

    #[test]
    fn enum_default_handles_future_symbols_and_is_validated() {
        let writer = parse_schema(r#"{"type":"enum","name":"State","symbols":["A","B"]}"#).unwrap();
        let reader =
            parse_schema(r#"{"type":"enum","name":"State","symbols":["A"],"default":"A"}"#)
                .unwrap();
        let report = compare(&writer, &reader);
        assert!(report.compatible);
        assert_eq!(report.migration_plan[0].action, "map_enum_default");
        assert!(
            parse_schema(r#"{"type":"enum","name":"State","symbols":["A"],"default":"B"}"#)
                .is_err()
        );
    }

    #[test]
    fn parsing_rejects_duplicate_aliases_and_union_branches_are_directional() {
        assert!(parse_schema(
            r#"{"type":"record","name":"R","aliases":["Old","Old"],"fields":[]}"#
        )
        .is_err());
        let writer = parse_schema(r#"["int","string"]"#).unwrap();
        let reader = parse_schema(r#"["long","string"]"#).unwrap();
        assert!(compare(&writer, &reader).compatible);
        assert!(!compare(&reader, &writer).compatible);
    }
}
