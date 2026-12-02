use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: usize = 1_048_576;
pub const MAX_DECLARATIONS: usize = 10_000;
pub const MAX_NESTING: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub components: BTreeMap<String, Component>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    pub imports: BTreeMap<String, Type>,
    pub exports: BTreeMap<String, Type>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Func {
        params: Vec<String>,
        results: Vec<String>,
    },
    Resource(String),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkPlan {
    pub order: Vec<String>,
    pub links: Vec<Link>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub importer: String,
    pub name: String,
    pub provider: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub component: String,
    pub symbol: String,
    pub detail: String,
}

impl Interface {
    /// Merge independently parsed interface files. Component names must be unique.
    pub fn merge<I>(interfaces: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = Self>,
    {
        let mut components = BTreeMap::new();
        for interface in interfaces {
            for (name, component) in interface.components {
                if components.insert(name.clone(), component).is_some() {
                    return Err(format!("duplicate component {name} across input files"));
                }
            }
        }
        Ok(Self { components })
    }

    /// Parse the bounded line-oriented format documented in README.md.
    pub fn parse(input: &str) -> Result<Self, String> {
        if input.len() > MAX_INPUT_BYTES {
            return Err(format!("input_limit: exceeds {MAX_INPUT_BYTES} bytes"));
        }
        let mut components: BTreeMap<String, Component> = BTreeMap::new();
        let mut current: Option<String> = None;
        let mut count = 0;
        let mut depth = 0;
        for (line_no, raw) in input.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            count += 1;
            if count > MAX_DECLARATIONS {
                return Err(format!("declaration_limit: exceeds {MAX_DECLARATIONS}"));
            }
            if line == "}" {
                if depth != 1 {
                    return Err(format!("line {}: unexpected closing brace", line_no + 1));
                }
                depth = 0;
                current = None;
                continue;
            }
            if depth > MAX_NESTING {
                return Err(format!("nesting_limit: exceeds {MAX_NESTING}"));
            }
            let words: Vec<&str> = line.split_whitespace().collect();
            match words.as_slice() {
                ["component", name, "{"] => {
                    if current.is_some() {
                        return Err(format!("line {}: nested component", line_no + 1));
                    }
                    if components.contains_key(*name) {
                        return Err(format!("line {}: duplicate component {name}", line_no + 1));
                    }
                    components.insert(
                        (*name).to_string(),
                        Component {
                            imports: BTreeMap::new(),
                            exports: BTreeMap::new(),
                        },
                    );
                    current = Some((*name).to_string());
                    depth = 1;
                }
                [kind, name, "resource", resource] if *kind == "import" || *kind == "export" => {
                    let c = component_mut(&mut components, &current, line_no)?;
                    insert_decl(
                        c,
                        kind,
                        name,
                        Type::Resource((*resource).to_string()),
                        line_no,
                    )?;
                }
                [kind, name, signature]
                    if (*kind == "import" || *kind == "export")
                        && signature.starts_with("func(") =>
                {
                    let ty =
                        parse_func(signature).map_err(|e| format!("line {}: {e}", line_no + 1))?;
                    let c = component_mut(&mut components, &current, line_no)?;
                    insert_decl(c, kind, name, ty, line_no)?;
                }
                _ => return Err(format!("line {}: invalid declaration", line_no + 1)),
            }
        }
        if depth != 0 {
            return Err("unexpected end of input: unclosed component".into());
        }
        Ok(Self { components })
    }

    pub fn resolve(&self) -> Result<LinkPlan, Vec<Diagnostic>> {
        let mut diagnostics = Vec::new();
        let mut links = Vec::new();
        let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for name in self.components.keys() {
            edges.insert(name.clone(), BTreeSet::new());
        }
        for (importer, component) in &self.components {
            for (symbol, expected) in &component.imports {
                let providers: Vec<_> = self
                    .components
                    .iter()
                    .filter(|(n, c)| *n != importer && c.exports.contains_key(symbol))
                    .collect();
                if providers.is_empty() {
                    diagnostics.push(Diagnostic {
                        code: "unresolved_import",
                        component: importer.clone(),
                        symbol: symbol.clone(),
                        detail: "no component exports this symbol".into(),
                    });
                    continue;
                }
                let matches: Vec<_> = providers
                    .iter()
                    .filter(|(_, c)| compatible(expected, c.exports.get(symbol).unwrap()))
                    .collect();
                if matches.is_empty() {
                    diagnostics.push(Diagnostic {
                        code: "type_mismatch",
                        component: importer.clone(),
                        symbol: symbol.clone(),
                        detail: providers
                            .iter()
                            .map(|(name, c)| {
                                format!("{name}: {}", mismatch_path(expected, &c.exports[symbol]))
                            })
                            .collect::<Vec<_>>()
                            .join("; "),
                    });
                    continue;
                }
                if matches.len() > 1 {
                    diagnostics.push(Diagnostic {
                        code: "ambiguous_import",
                        component: importer.clone(),
                        symbol: symbol.clone(),
                        detail: "multiple compatible providers".into(),
                    });
                    continue;
                }
                let provider = matches[0].0.clone();
                edges.get_mut(&provider).unwrap().insert(importer.clone());
                links.push(Link {
                    importer: importer.clone(),
                    name: symbol.clone(),
                    provider,
                });
            }
        }
        links.sort_by(|a, b| {
            (&a.importer, &a.name, &a.provider).cmp(&(&b.importer, &b.name, &b.provider))
        });
        let order = toposort(&edges);
        if let Some(cyclic) = order.as_ref().err() {
            for name in cyclic {
                diagnostics.push(Diagnostic {
                    code: "dependency_cycle",
                    component: name.clone(),
                    symbol: String::new(),
                    detail: "component participates in a dependency cycle".into(),
                });
            }
        }
        if diagnostics.is_empty() {
            Ok(LinkPlan {
                order: order.unwrap(),
                links,
            })
        } else {
            diagnostics.sort_by(|a, b| {
                (&a.component, &a.symbol, &a.code).cmp(&(&b.component, &b.symbol, &b.code))
            });
            Err(diagnostics)
        }
    }
}
fn component_mut<'a>(
    cs: &'a mut BTreeMap<String, Component>,
    current: &Option<String>,
    line: usize,
) -> Result<&'a mut Component, String> {
    current
        .as_ref()
        .and_then(|n| cs.get_mut(n))
        .ok_or_else(|| format!("line {}: declaration outside component", line + 1))
}
fn insert_decl(
    c: &mut Component,
    kind: &str,
    name: &str,
    ty: Type,
    line: usize,
) -> Result<(), String> {
    let map = if kind == "import" {
        &mut c.imports
    } else {
        &mut c.exports
    };
    if map.insert(name.into(), ty).is_some() {
        return Err(format!("line {}: duplicate {kind} {name}", line + 1));
    }
    Ok(())
}
fn parse_func(s: &str) -> Result<Type, String> {
    let rest = s.strip_prefix("func(").ok_or("expected func signature")?;
    let (params, tail) = rest
        .split_once(")->")
        .ok_or("expected )-> in function signature")?;
    let result = tail.strip_suffix(';').unwrap_or(tail);
    let result = result
        .strip_prefix('(')
        .and_then(|x| x.strip_suffix(')'))
        .ok_or("results must be parenthesized")?;
    let parse = |v: &str| -> Result<Vec<String>, String> {
        if v.is_empty() {
            return Ok(vec![]);
        }
        v.split(',')
            .map(|t| {
                let t = t.trim();
                if valid_type(t) {
                    Ok(t.into())
                } else {
                    Err(format!("invalid value type {t}"))
                }
            })
            .collect()
    };
    Ok(Type::Func {
        params: parse(params)?,
        results: parse(result)?,
    })
}
fn valid_type(s: &str) -> bool {
    matches!(
        s,
        "bool"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "s8"
            | "s16"
            | "s32"
            | "s64"
            | "f32"
            | "f64"
            | "string"
            | "char"
    )
}
fn compatible(a: &Type, b: &Type) -> bool {
    a == b
}
fn mismatch_path(expected: &Type, found: &Type) -> String {
    match (expected, found) {
        (
            Type::Func {
                params: ep,
                results: er,
            },
            Type::Func {
                params: fp,
                results: fr,
            },
        ) => {
            for (i, (a, b)) in ep.iter().zip(fp).enumerate() {
                if a != b {
                    return format!("parameter[{i}] expected {a}, found {b}");
                }
            }
            if ep.len() != fp.len() {
                return format!("parameter count expected {}, found {}", ep.len(), fp.len());
            }
            for (i, (a, b)) in er.iter().zip(fr).enumerate() {
                if a != b {
                    return format!("result[{i}] expected {a}, found {b}");
                }
            }
            format!("result count expected {}, found {}", er.len(), fr.len())
        }
        (Type::Resource(a), Type::Resource(b)) => format!("resource type expected {a}, found {b}"),
        _ => format!("kind expected {expected:?}, found {found:?}"),
    }
}
fn toposort(edges: &BTreeMap<String, BTreeSet<String>>) -> Result<Vec<String>, Vec<String>> {
    let mut indegree: BTreeMap<String, usize> = edges.keys().map(|n| (n.clone(), 0)).collect();
    for tos in edges.values() {
        for to in tos {
            *indegree.get_mut(to).unwrap() += 1;
        }
    }
    let mut ready: BTreeSet<String> = indegree
        .iter()
        .filter(|(_, d)| **d == 0)
        .map(|(n, _)| n.clone())
        .collect();
    let mut out = Vec::new();
    while let Some(n) = ready.pop_first() {
        out.push(n.clone());
        for to in &edges[&n] {
            let d = indegree.get_mut(to).unwrap();
            *d -= 1;
            if *d == 0 {
                ready.insert(to.clone());
            }
        }
    }
    if out.len() == edges.len() {
        Ok(out)
    } else {
        Err(indegree
            .into_iter()
            .filter(|(_, d)| *d > 0)
            .map(|(n, _)| n)
            .collect())
    }
}

impl LinkPlan {
    pub fn canonical_json(&self) -> String {
        let links = self
            .links
            .iter()
            .map(|l| {
                format!(
                    "{{\"importer\":{},\"name\":{},\"provider\":{}}}",
                    quote(&l.importer),
                    quote(&l.name),
                    quote(&l.provider)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"links\":[{links}],\"order\":[{}]}}",
            self.order
                .iter()
                .map(|n| quote(n))
                .collect::<Vec<_>>()
                .join(",")
        )
    }
}
pub fn diagnostics_json(ds: &[Diagnostic]) -> String {
    format!(
        "{{\"diagnostics\":[{}]}}",
        ds.iter()
            .map(|d| format!(
                "{{\"code\":{},\"component\":{},\"detail\":{},\"symbol\":{}}}",
                quote(d.code),
                quote(&d.component),
                quote(&d.detail),
                quote(&d.symbol)
            ))
            .collect::<Vec<_>>()
            .join(",")
    )
}
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compatible_plan_is_stable() {
        let x="component app {\nimport run func(string)->(u32);\n}\ncomponent lib {\nexport run func(string)->(u32);\n}";
        let i = Interface::parse(x).unwrap();
        assert_eq!(i.resolve().unwrap().canonical_json(),"{\"links\":[{\"importer\":\"app\",\"name\":\"run\",\"provider\":\"lib\"}],\"order\":[\"lib\",\"app\"]}");
        assert_eq!(i.resolve().unwrap(), i.resolve().unwrap());
    }
    #[test]
    fn rejects_mismatch_missing_cycle_and_limits() {
        let bad="component a {\nimport f func(u32)->();\n}\ncomponent b {\nexport f func(string)->();\n}";
        assert_eq!(
            Interface::parse(bad).unwrap().resolve().unwrap_err()[0].code,
            "type_mismatch"
        );
        let missing = "component a {\nimport x resource file;\n}";
        assert_eq!(
            Interface::parse(missing).unwrap().resolve().unwrap_err()[0].code,
            "unresolved_import"
        );
        let cycle="component a {\nimport y resource r;\nexport x resource r;\n}\ncomponent b {\nimport x resource r;\nexport y resource r;\n}";
        assert!(Interface::parse(cycle)
            .unwrap()
            .resolve()
            .unwrap_err()
            .iter()
            .any(|d| d.code == "dependency_cycle"));
        assert!(Interface::parse(&" ".repeat(MAX_INPUT_BYTES + 1))
            .unwrap_err()
            .starts_with("input_limit"));
    }
}
