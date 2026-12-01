use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

const MAX_LOCKFILE: u64 = 16 * 1024 * 1024;
const PARSER_VERSION: &str = "1.0.0";

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub source: String,
    pub code: String,
    pub message: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub version: String,
    pub purl: String,
    pub license: Option<String>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Edge {
    pub from: String,
    pub to: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Component {
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub version: String,
    pub purl: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub licenses: Option<LicenseChoice>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct LicenseChoice {
    pub expression: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Dependency {
    #[serde(rename = "ref")]
    pub reference: String,
    pub depends_on: Vec<String>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Sbom {
    pub bom_format: String,
    pub spec_version: String,
    pub version: u32,
    pub metadata: Metadata,
    pub components: Vec<Component>,
    pub dependencies: Vec<Dependency>,
    pub source_files: Vec<String>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Metadata {
    pub tools: Vec<Tool>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Tool {
    pub name: String,
    pub version: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct PolicyResult {
    pub package: String,
    pub license: Option<String>,
    pub decision: String,
    pub reason: String,
}
#[derive(Clone, Debug)]
pub struct Policy {
    pub allow: BTreeSet<String>,
    pub deny: BTreeSet<String>,
    pub unknown: UnknownAction,
}
#[derive(Clone, Copy, Debug)]
pub enum UnknownAction {
    Allow,
    Deny,
}

impl Policy {
    pub fn evaluate(&self, packages: &[Package]) -> Vec<PolicyResult> {
        packages
            .iter()
            .map(|p| {
                let normalized = p.license.as_deref().and_then(normalize_expression);
                let (decision, reason) = match normalized.as_deref() {
                    Some(expr) if self.deny.contains(expr) => {
                        ("deny", "license is explicitly denied")
                    }
                    Some(expr) if self.allow.contains(expr) => {
                        ("allow", "license is explicitly allowed")
                    }
                    Some(_) => ("deny", "license expression is not allowed"),
                    None => match self.unknown {
                        UnknownAction::Allow => {
                            ("allow", "license is unknown; policy allows unknowns")
                        }
                        UnknownAction::Deny => {
                            ("deny", "license is unknown; policy denies unknowns")
                        }
                    },
                };
                PolicyResult {
                    package: format!("{}@{}", p.name, p.version),
                    license: normalized,
                    decision: decision.into(),
                    reason: reason.into(),
                }
            })
            .collect()
    }
}

/// Canonicalizes simple SPDX expressions while preserving AND/OR/parentheses semantics.
/// Rejects malformed input and the deprecated `+` suffix so callers cannot silently misclassify it.
pub fn normalize_expression(input: &str) -> Option<String> {
    let mut tokens = Vec::new();
    let mut word = String::new();
    let mut depth = 0i32;
    let flush = |word: &mut String, tokens: &mut Vec<String>| {
        if !word.is_empty() {
            tokens.push(std::mem::take(word));
        }
    };
    for c in input.chars() {
        match c {
            '(' => {
                flush(&mut word, &mut tokens);
                tokens.push("(".into());
                depth += 1;
            }
            ')' => {
                flush(&mut word, &mut tokens);
                if depth == 0 {
                    return None;
                }
                tokens.push(")".into());
                depth -= 1;
            }
            c if c.is_whitespace() => flush(&mut word, &mut tokens),
            '+' => return None,
            c if c.is_ascii_alphanumeric() || ".-_".contains(c) => word.push(c),
            _ => return None,
        }
    }
    flush(&mut word, &mut tokens);
    if depth != 0 || tokens.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    let mut expect_operand = true;
    let mut previous_was_close = false;
    for (i, token) in tokens.iter().enumerate() {
        let upper = token.to_ascii_uppercase();
        if token == "(" {
            if !expect_operand || previous_was_close {
                return None;
            }
            expect_operand = true;
            previous_was_close = false;
            out.push(token.clone());
        } else if token == ")" {
            if expect_operand || i == 0 {
                return None;
            }
            expect_operand = false;
            previous_was_close = true;
            out.push(token.clone());
        } else if matches!(upper.as_str(), "AND" | "OR" | "WITH") {
            if expect_operand {
                return None;
            }
            expect_operand = true;
            previous_was_close = false;
            out.push(upper);
        } else {
            if !expect_operand {
                return None;
            }
            expect_operand = false;
            previous_was_close = false;
            out.push(token.clone());
        }
    }
    if expect_operand {
        return None;
    }
    let mut result = String::new();
    for token in out {
        if token == ")" {
            result = result.trim_end().to_string();
        } else if !result.is_empty() && !result.ends_with('(') {
            result.push(' ');
        }
        result.push_str(&token);
    }
    Some(result)
}

#[derive(Default)]
struct RawPkg {
    name: String,
    version: String,
    license: Option<String>,
    deps: Vec<String>,
}
fn package_key(name: &str, version: &str) -> String {
    format!("{}@{}", name, version)
}
fn component_purl(name: &str, version: &str) -> String {
    format!("pkg:{}@{}", name, version)
}
fn parse_cargo(
    path: &str,
    text: &str,
    packages: &mut BTreeMap<String, RawPkg>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let value: toml::Value = match text.parse() {
        Ok(v) => v,
        Err(e) => {
            diagnostics.push(Diagnostic {
                source: path.into(),
                code: "PARSE_ERROR".into(),
                message: e.to_string(),
            });
            return;
        }
    };
    if let Some(rows) = value.get("package").and_then(toml::Value::as_array) {
        for row in rows {
            let (Some(name), Some(version)) = (
                row.get("name").and_then(toml::Value::as_str),
                row.get("version").and_then(toml::Value::as_str),
            ) else {
                continue;
            };
            let mut p = RawPkg {
                name: name.into(),
                version: version.into(),
                license: row
                    .get("license")
                    .and_then(toml::Value::as_str)
                    .and_then(normalize_expression),
                deps: Vec::new(),
            };
            if let Some(ds) = row.get("dependencies").and_then(toml::Value::as_array) {
                for d in ds {
                    if let Some(s) = d.as_str() {
                        p.deps
                            .push(s.split_whitespace().next().unwrap_or(s).to_string())
                    } else if let Some(n) = d.get("name").and_then(toml::Value::as_str) {
                        p.deps.push(n.into())
                    }
                }
            }
            packages.insert(package_key(name, version), p);
        }
    }
}
fn parse_npm(
    path: &str,
    text: &str,
    packages: &mut BTreeMap<String, RawPkg>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let v: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            diagnostics.push(Diagnostic {
                source: path.into(),
                code: "PARSE_ERROR".into(),
                message: e.to_string(),
            });
            return;
        }
    };
    if let Some(rows) = v.get("packages").and_then(|x| x.as_object()) {
        for (loc, row) in rows {
            if loc.is_empty() {
                continue;
            }
            let (Some(name), Some(ver)) = (
                row.get("name")
                    .and_then(|x| x.as_str())
                    .or_else(|| loc.rsplit("node_modules/").next()),
                row.get("version").and_then(|x| x.as_str()),
            ) else {
                continue;
            };
            let mut p = RawPkg {
                name: name.into(),
                version: ver.into(),
                license: row
                    .get("license")
                    .and_then(|x| x.as_str())
                    .and_then(normalize_expression),
                deps: Vec::new(),
            };
            if let Some(ds) = row.get("dependencies").and_then(|x| x.as_object()) {
                p.deps.extend(ds.keys().cloned())
            }
            packages.insert(package_key(name, ver), p);
        }
    }
}
pub fn scan(root: &Path) -> Result<Sbom, String> {
    scan_inner(root, None)
}
pub fn scan_excluding(root: &Path, excluded: Option<&Path>) -> Result<Sbom, String> {
    scan_inner(root, excluded)
}
fn scan_inner(root: &Path, excluded: Option<&Path>) -> Result<Sbom, String> {
    let mut paths = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut diagnostics = Vec::new();
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let p = entry.path();
            if excluded.is_some_and(|excluded| p == excluded) {
                continue;
            }
            let file_type = entry.file_type().map_err(|e| e.to_string())?;
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                let name = p.file_name().and_then(|x| x.to_str()).unwrap_or("");
                if !matches!(name, ".git" | "target" | "node_modules" | "vendor") {
                    stack.push(p)
                }
            } else if matches!(
                p.file_name().and_then(|x| x.to_str()),
                Some("Cargo.lock" | "package-lock.json")
            ) {
                paths.push(p)
            }
        }
    }
    paths.sort();
    let mut packages: BTreeMap<String, RawPkg> = BTreeMap::new();
    let mut sources = Vec::new();
    for p in paths {
        let rel = p
            .strip_prefix(root)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('\\', "/");
        let meta = fs::metadata(&p).map_err(|e| e.to_string())?;
        if meta.len() > MAX_LOCKFILE {
            diagnostics.push(Diagnostic {
                source: rel,
                code: "SIZE_LIMIT".into(),
                message: format!("lockfile exceeds {MAX_LOCKFILE} bytes"),
            });
            continue;
        }
        let data = fs::read(&p).map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&data);
        sources.push(rel.clone());
        if p.file_name().and_then(|s| s.to_str()) == Some("Cargo.lock") {
            parse_cargo(&rel, &text, &mut packages, &mut diagnostics)
        } else {
            parse_npm(&rel, &text, &mut packages, &mut diagnostics)
        }
    }
    let mut edges = BTreeSet::new();
    let byname: BTreeMap<String, Vec<String>> = {
        let mut m: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (key, p) in &packages {
            m.entry(p.name.clone()).or_default().push(key.clone())
        }
        m
    };
    for (key, p) in &packages {
        for dep in &p.deps {
            if let Some(matches) = byname.get(dep) {
                for target in matches {
                    edges.insert((key.clone(), target.clone()));
                }
            }
        }
    }
    let components: Vec<_> = packages
        .values()
        .map(|p| Component {
            kind: "library".into(),
            name: p.name.clone(),
            version: p.version.clone(),
            purl: component_purl(&p.name, &p.version),
            licenses: p
                .license
                .clone()
                .map(|expression| LicenseChoice { expression }),
        })
        .collect();
    let dependencies: Vec<_> = packages
        .keys()
        .map(|k| Dependency {
            reference: component_purl(&packages[k].name, &packages[k].version),
            depends_on: edges
                .iter()
                .filter(|(from, _)| from == k)
                .map(|(_, to)| component_purl(&packages[to].name, &packages[to].version))
                .collect(),
        })
        .collect();
    Ok(Sbom {
        bom_format: "CycloneDX".into(),
        spec_version: "1.5".into(),
        version: 1,
        metadata: Metadata {
            tools: vec![Tool {
                name: "source-sbom-engine".into(),
                version: PARSER_VERSION.into(),
            }],
        },
        components,
        dependencies,
        source_files: sources,
        diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixtures_produce_edges_policy_and_stable_output() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let a = scan(&root).unwrap();
        let b = scan(&root).unwrap();
        assert_eq!(
            serde_json::to_vec(&a).unwrap(),
            serde_json::to_vec(&b).unwrap()
        );
        assert_eq!(a.components.len(), 4);
        assert!(a.dependencies.iter().any(|d| {
            d.reference == "pkg:root-app@1.0.0" && d.depends_on.contains(&"pkg:serde@1.0.0".into())
        }));
        assert!(a
            .dependencies
            .iter()
            .any(|d| d.reference == "pkg:root-app@1.0.0"
                && d.depends_on.contains(&"pkg:serde@1.0.0".into())));
        let ps: Vec<_> = a
            .components
            .iter()
            .map(|c| Package {
                name: c.name.clone(),
                version: c.version.clone(),
                purl: c.purl.clone(),
                license: c.licenses.as_ref().map(|x| x.expression.clone()),
            })
            .collect();
        let policy = Policy {
            allow: ["MIT".into(), "MIT OR Apache-2.0".into(), "ISC".into()]
                .into_iter()
                .collect(),
            deny: BTreeSet::new(),
            unknown: UnknownAction::Deny,
        };
        let results = policy.evaluate(&ps);
        assert_eq!(results.iter().filter(|x| x.decision == "allow").count(), 3);
        assert_eq!(
            results
                .iter()
                .find(|x| x.package == "root-app@1.0.0")
                .unwrap()
                .decision,
            "deny"
        );
    }
    #[test]
    fn expression_normalization_rejects_malformed() {
        assert_eq!(
            normalize_expression("mit   OR apache-2.0").as_deref(),
            Some("mit OR apache-2.0")
        );
        assert_eq!(normalize_expression("GPL-3.0+"), None);
        assert_eq!(normalize_expression("(MIT OR Apache-2.0"), None);
        assert_eq!(normalize_expression("MIT Apache-2.0"), None);
        assert_eq!(normalize_expression("MIT OR OR Apache-2.0"), None);
        assert_eq!(normalize_expression("MIT (Apache-2.0)"), None);
    }
}
