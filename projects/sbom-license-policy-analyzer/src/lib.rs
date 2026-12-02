use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
use thiserror::Error;

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_EXPR: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub allow: BTreeSet<String>,
    pub deny: BTreeSet<String>,
    pub review: BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Component {
    pub identity: String,
    pub name: String,
    pub version: String,
    pub provenance: String,
    pub expression: Option<String>,
    pub normalized: Option<String>,
    pub decision: String,
    pub explanation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub schema_version: u32,
    pub format: String,
    pub components: Vec<Component>,
    pub duplicates: Vec<String>,
    pub malformed: Vec<String>,
    pub counts: BTreeMap<String, usize>,
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("input exceeds 16 MiB limit")]
    TooLarge,
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported or malformed SBOM format")]
    Format,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Expr {
    Id(String, Option<String>),
    And(Vec<Expr>),
    Or(Vec<Expr>),
}

struct Parser<'a> {
    input: &'a [u8],
    offset: usize,
}

impl Parser<'_> {
    fn whitespace(&mut self) {
        while self
            .input
            .get(self.offset)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.offset += 1;
        }
    }

    fn word(&mut self) -> Result<String, String> {
        self.whitespace();
        let start = self.offset;
        while self
            .input
            .get(self.offset)
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || b".-+_".contains(byte))
        {
            self.offset += 1;
        }
        if start == self.offset {
            return Err(format!("expected identifier at byte {}", self.offset));
        }
        String::from_utf8(self.input[start..self.offset].to_vec())
            .map_err(|_| format!("invalid identifier at byte {start}"))
    }

    fn keyword(&mut self, keyword: &str) -> bool {
        self.whitespace();
        let end = self.offset + keyword.len();
        if end <= self.input.len()
            && self.input[self.offset..end].eq_ignore_ascii_case(keyword.as_bytes())
            && self
                .input
                .get(end)
                .is_none_or(|byte| !byte.is_ascii_alphanumeric())
        {
            self.offset = end;
            true
        } else {
            false
        }
    }

    fn atom(&mut self) -> Result<Expr, String> {
        self.whitespace();
        if self.input.get(self.offset) == Some(&b'(') {
            self.offset += 1;
            let expr = self.or()?;
            self.whitespace();
            if self.input.get(self.offset) != Some(&b')') {
                return Err("missing ')'".into());
            }
            self.offset += 1;
            return Ok(expr);
        }
        let id = self.word()?;
        if id.eq_ignore_ascii_case("AND")
            || id.eq_ignore_ascii_case("OR")
            || id.eq_ignore_ascii_case("WITH")
        {
            return Err(format!(
                "operator cannot be used as identifier at byte {}",
                self.offset - id.len()
            ));
        }
        let exception = if self.keyword("WITH") {
            let value = self.word()?;
            if value.eq_ignore_ascii_case("AND")
                || value.eq_ignore_ascii_case("OR")
                || value.eq_ignore_ascii_case("WITH")
            {
                return Err(format!(
                    "invalid exception identifier at byte {}",
                    self.offset - value.len()
                ));
            }
            Some(value)
        } else {
            None
        };
        Ok(Expr::Id(id, exception))
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut items = vec![self.atom()?];
        while self.keyword("AND") {
            items.push(self.atom()?);
        }
        Ok(if items.len() == 1 {
            items.remove(0)
        } else {
            Expr::And(items)
        })
    }

    fn or(&mut self) -> Result<Expr, String> {
        let mut items = vec![self.and()?];
        while self.keyword("OR") {
            items.push(self.and()?);
        }
        Ok(if items.len() == 1 {
            items.remove(0)
        } else {
            Expr::Or(items)
        })
    }
}

fn render(expr: &Expr) -> String {
    match expr {
        Expr::Id(id, Some(exception)) => format!("{id} WITH {exception}"),
        Expr::Id(id, None) => id.clone(),
        Expr::And(items) => items
            .iter()
            .map(|item| {
                if matches!(item, Expr::Or(_)) {
                    format!("({})", render(item))
                } else {
                    render(item)
                }
            })
            .collect::<Vec<_>>()
            .join(" AND "),
        Expr::Or(items) => items
            .iter()
            .map(|item| {
                if matches!(item, Expr::And(_)) {
                    format!("({})", render(item))
                } else {
                    render(item)
                }
            })
            .collect::<Vec<_>>()
            .join(" OR "),
    }
}

pub fn normalize(expression: &str) -> Result<String, String> {
    if expression.is_empty() || expression.len() > MAX_EXPR {
        return Err("empty or oversized expression".into());
    }
    let mut parser = Parser {
        input: expression.as_bytes(),
        offset: 0,
    };
    let expr = parser.or()?;
    parser.whitespace();
    if parser.offset != parser.input.len() {
        return Err(format!("unexpected token at byte {}", parser.offset));
    }
    Ok(render(&expr))
}

fn identifiers(expr: &Expr, output: &mut Vec<String>) {
    match expr {
        Expr::Id(id, exception) => {
            output.push(id.clone());
            if let Some(exception) = exception {
                output.push(exception.clone());
            }
        }
        Expr::And(items) | Expr::Or(items) => {
            for item in items {
                identifiers(item, output);
            }
        }
    }
}

fn outcome(raw: Option<&str>, policy: &Policy) -> (Option<String>, String, String) {
    let Some(raw) = raw else {
        return (
            None,
            "unknown".into(),
            "no declared license expression".into(),
        );
    };
    let expr = match normalize(raw) {
        Ok(_) => match parse_expr(raw) {
            Ok(expr) => expr,
            Err(error) => {
                return (
                    None,
                    "unknown".into(),
                    format!("ambiguous expression: {error}"),
                )
            }
        },
        Err(error) => {
            return (
                None,
                "unknown".into(),
                format!("ambiguous expression: {error}"),
            )
        }
    };
    let normalized = render(&expr);
    let mut ids = Vec::new();
    identifiers(&expr, &mut ids);
    if ids.iter().any(|id| policy.deny.contains(id)) {
        (
            Some(normalized),
            "deny".into(),
            "expression contains a denied identifier".into(),
        )
    } else if ids.iter().any(|id| policy.review.contains(id)) {
        (
            Some(normalized),
            "review".into(),
            "expression contains an identifier requiring review".into(),
        )
    } else if ids.iter().all(|id| policy.allow.contains(id)) {
        (
            Some(normalized),
            "allow".into(),
            "all identifiers are allowed".into(),
        )
    } else {
        (
            Some(normalized),
            "unknown".into(),
            "policy does not classify every identifier".into(),
        )
    }
}

fn parse_expr(expression: &str) -> Result<Expr, String> {
    let mut parser = Parser {
        input: expression.as_bytes(),
        offset: 0,
    };
    let expr = parser.or()?;
    parser.whitespace();
    if parser.offset != parser.input.len() {
        return Err(format!("unexpected token at byte {}", parser.offset));
    }
    Ok(expr)
}

fn string<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(serde_json::Value::as_str)
}

fn component_expression(component: &serde_json::Value) -> Option<String> {
    let licenses = component.get("licenses")?.as_array()?;
    licenses.iter().find_map(|license| {
        license
            .get("expression")
            .and_then(serde_json::Value::as_str)
            .or_else(|| license.get("license").and_then(|item| string(item, "id")))
            .or_else(|| license.get("license").and_then(|item| string(item, "name")))
            .map(str::to_owned)
    })
}

pub fn analyze_bytes(bytes: &[u8], policy: &Policy) -> Result<Report, Error> {
    if bytes.len() > MAX_BYTES {
        return Err(Error::TooLarge);
    }
    let value: serde_json::Value = serde_json::from_slice(bytes)?;
    let mut raw = Vec::<(String, String, String, String, Option<String>)>::new();
    let mut malformed = Vec::new();
    let format;

    if string(&value, "bomFormat") == Some("CycloneDX") {
        format = "CycloneDX";
        let components = value
            .get("components")
            .and_then(serde_json::Value::as_array)
            .ok_or(Error::Format)?;
        for (index, component) in components.iter().enumerate() {
            let Some(name) = string(component, "name").filter(|name| !name.is_empty()) else {
                malformed.push(format!("component[{index}]: missing name"));
                continue;
            };
            let version = string(component, "version").unwrap_or("");
            let identity = string(component, "purl")
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{name}@{version}"));
            raw.push((
                identity,
                name.to_owned(),
                version.to_owned(),
                format!("CycloneDX component[{index}]"),
                component_expression(component),
            ));
        }
    } else if value
        .get("spdxVersion")
        .and_then(serde_json::Value::as_str)
        .is_some()
    {
        format = "SPDX";
        let packages = value
            .get("packages")
            .and_then(serde_json::Value::as_array)
            .ok_or(Error::Format)?;
        for (index, package) in packages.iter().enumerate() {
            let Some(name) = string(package, "name").filter(|name| !name.is_empty()) else {
                malformed.push(format!("package[{index}]: missing name"));
                continue;
            };
            let version = string(package, "versionInfo").unwrap_or("");
            let purl = package
                .get("externalRefs")
                .and_then(serde_json::Value::as_array)
                .and_then(|refs| {
                    refs.iter().find_map(|reference| {
                        (string(reference, "referenceType") == Some("purl"))
                            .then(|| string(reference, "referenceLocator"))
                            .flatten()
                    })
                });
            let identity = purl
                .map(str::to_owned)
                .or_else(|| string(package, "SPDXID").map(str::to_owned))
                .unwrap_or_else(|| format!("{name}@{version}"));
            let expression = ["licenseConcluded", "licenseDeclared"]
                .into_iter()
                .filter_map(|key| string(package, key))
                .find(|value| !matches!(*value, "NOASSERTION" | "NONE"))
                .map(str::to_owned);
            raw.push((
                identity,
                name.to_owned(),
                version.to_owned(),
                format!("SPDX package[{index}]"),
                expression,
            ));
        }
    } else {
        return Err(Error::Format);
    }

    raw.sort_by(|left, right| left.0.cmp(&right.0).then(left.3.cmp(&right.3)));
    let mut seen = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    let mut counts = BTreeMap::new();
    let components = raw
        .into_iter()
        .map(|(identity, name, version, provenance, expression)| {
            if !seen.insert(identity.clone()) {
                duplicates.insert(identity.clone());
            }
            let (normalized, decision, explanation) = outcome(expression.as_deref(), policy);
            *counts.entry(decision.clone()).or_insert(0) += 1;
            Component {
                identity,
                name,
                version,
                provenance,
                expression,
                normalized,
                decision,
                explanation,
            }
        })
        .collect();
    Ok(Report {
        schema_version: 1,
        format: format.into(),
        components,
        duplicates: duplicates.into_iter().collect(),
        malformed,
        counts,
    })
}

pub fn analyze_path(path: &Path, policy: &Policy) -> Result<Report, Error> {
    let metadata = fs::metadata(path)?;
    if metadata.len() > MAX_BYTES as u64 {
        return Err(Error::TooLarge);
    }
    analyze_bytes(&fs::read(path)?, policy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expression_precedence_and_validation() {
        assert_eq!(
            normalize("mit or (Apache-2.0 AND GPL-2.0-only WITH Classpath-exception-2.0)").unwrap(),
            "mit OR (Apache-2.0 AND GPL-2.0-only WITH Classpath-exception-2.0)"
        );
        for invalid in [
            "",
            "MIT AND",
            "AND MIT",
            "MIT OR OR Apache-2.0",
            "MIT trailing",
            "MIT WITH",
        ] {
            assert!(normalize(invalid).is_err(), "accepted {invalid:?}");
        }
    }

    #[test]
    fn parsers_policy_duplicates_and_malformed() {
        let policy = Policy {
            allow: ["MIT".into()].into(),
            deny: ["GPL-3.0-only".into()].into(),
            review: BTreeSet::new(),
        };
        let cyclone = br#"{"bomFormat":"CycloneDX","components":[{"name":"z","purl":"pkg:npm/z@1","licenses":[{"expression":"MIT"}]},{"name":"a","purl":"pkg:npm/a@1","licenses":[{"license":{"id":"GPL-3.0-only"}}]},{"name":"z","purl":"pkg:npm/z@1"},{}]}"#;
        let report = analyze_bytes(cyclone, &policy).unwrap();
        assert_eq!(report.counts["allow"], 1);
        assert_eq!(report.counts["deny"], 1);
        assert_eq!(report.counts["unknown"], 1);
        assert_eq!(report.duplicates, ["pkg:npm/z@1"]);
        assert_eq!(report.malformed, ["component[3]: missing name"]);
        assert_eq!(report.components[0].identity, "pkg:npm/a@1");

        let spdx = br#"{"spdxVersion":"SPDX-2.3","packages":[{"name":"lib","versionInfo":"1","SPDXID":"SPDXRef-lib","licenseConcluded":"NOASSERTION","licenseDeclared":"MIT","externalRefs":[{"referenceType":"purl","referenceLocator":"pkg:cargo/lib@1"}]}]}"#;
        assert_eq!(
            analyze_bytes(spdx, &policy).unwrap().components[0]
                .normalized
                .as_deref(),
            Some("MIT")
        );
    }

    #[test]
    fn limits_and_format_errors() {
        assert!(matches!(
            analyze_bytes(&vec![b' '; MAX_BYTES + 1], &Policy::default()),
            Err(Error::TooLarge)
        ));
        assert!(matches!(
            analyze_bytes(br#"{"bomFormat":"CycloneDX"}"#, &Policy::default()),
            Err(Error::Format)
        ));
    }
}
