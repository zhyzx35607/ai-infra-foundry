use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

pub const MANIFEST_VERSION: u32 = 1;
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;
pub const MAX_TOOLS_PER_MANIFEST: usize = 1024;
pub const MAX_MANIFESTS: usize = 256;
pub const MAX_NAME_BYTES: usize = 128;
pub const MAX_SCHEMA_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub manifest_version: u32,
    pub server: String,
    pub version: String,
    pub tools: Vec<Tool>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    pub transport: Transport,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Transport {
    Stdio { command: String, args: Vec<String> },
    Http { url: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub manifest: Option<String>,
    pub tool: Option<String>,
    pub message: String,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Invocation {
    pub id: String,
    pub server: String,
    pub server_version: String,
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    pub transport: Transport,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Catalog {
    pub catalog_version: u32,
    pub digest: String,
    pub invocations: Vec<Invocation>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompileOutput {
    pub catalog: Option<Catalog>,
    pub diagnostics: Vec<Diagnostic>,
}

fn diag(
    code: &str,
    manifest: Option<&str>,
    tool: Option<&str>,
    message: impl Into<String>,
) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        manifest: manifest.map(str::to_owned),
        tool: tool.map(str::to_owned),
        message: message.into(),
    }
}

pub fn parse_manifest(source: &str, label: &str) -> Result<Manifest, Vec<Diagnostic>> {
    if source.len() > MAX_MANIFEST_BYTES {
        return Err(vec![diag(
            "manifest_too_large",
            Some(label),
            None,
            format!("manifest exceeds {MAX_MANIFEST_BYTES} bytes"),
        )]);
    }
    let manifest: Manifest = serde_json::from_str(source)
        .map_err(|e| vec![diag("invalid_manifest", Some(label), None, e.to_string())])?;
    if manifest.manifest_version != MANIFEST_VERSION {
        return Err(vec![diag(
            "unsupported_manifest_version",
            Some(label),
            None,
            format!(
                "expected manifest_version {MANIFEST_VERSION}, found {}",
                manifest.manifest_version
            ),
        )]);
    }
    if manifest.tools.len() > MAX_TOOLS_PER_MANIFEST {
        return Err(vec![diag(
            "too_many_tools",
            Some(label),
            None,
            format!("manifest has more than {MAX_TOOLS_PER_MANIFEST} tools"),
        )]);
    }
    Ok(manifest)
}

fn valid_identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_NAME_BYTES
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
}

fn safe_schema(schema: &serde_json::Value) -> bool {
    let Some(object) = schema.as_object() else {
        return false;
    };
    object.get("type").and_then(|v| v.as_str()) == Some("object")
        && object
            .get("properties")
            .is_none_or(serde_json::Value::is_object)
        && object.get("required").is_none_or(|v| {
            v.as_array()
                .is_some_and(|a| a.iter().all(serde_json::Value::is_string))
        })
        && object
            .get("additionalProperties")
            .is_none_or(|v| v == false || v.is_object())
        && schema.to_string().len() <= MAX_SCHEMA_BYTES
}

fn schema_shape(schema: &serde_json::Value) -> serde_json::Value {
    let mut normalized = schema.clone();
    if let Some(obj) = normalized.as_object_mut() {
        if let Some(props) = obj
            .get_mut("properties")
            .and_then(serde_json::Value::as_object_mut)
        {
            for property in props.values_mut() {
                if let Some(p) = property.as_object_mut() {
                    p.remove("description");
                }
            }
        }
        obj.remove("title");
        obj.remove("description");
    }
    normalized
}

fn transport_safe(t: &Transport) -> bool {
    match t {
        Transport::Stdio { command, args } => {
            valid_identifier(command) && !args.iter().any(|a| a.contains('\0') || a.len() > 4096)
        }
        Transport::Http { url } => {
            url.starts_with("https://") && !url.contains('@') && !url.chars().any(char::is_control)
        }
    }
}

pub fn compile(manifests: Vec<(String, Manifest)>) -> CompileOutput {
    let mut diagnostics = Vec::new();
    if manifests.len() > MAX_MANIFESTS {
        diagnostics.push(diag(
            "too_many_manifests",
            None,
            None,
            format!("input has more than {MAX_MANIFESTS} manifests"),
        ));
        return CompileOutput {
            catalog: None,
            diagnostics,
        };
    }
    let mut server_versions: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut names: BTreeMap<String, (String, String, serde_json::Value)> = BTreeMap::new();
    let mut invocations = Vec::new();
    for (label, manifest) in manifests {
        if manifest.manifest_version != MANIFEST_VERSION {
            diagnostics.push(diag(
                "unsupported_manifest_version",
                Some(&label),
                None,
                format!(
                    "expected manifest_version {MANIFEST_VERSION}, found {}",
                    manifest.manifest_version
                ),
            ));
            continue;
        }
        if !valid_identifier(&manifest.server) || manifest.version.trim().is_empty() {
            diagnostics.push(diag(
                "invalid_server_identity",
                Some(&label),
                None,
                "server and version must be non-empty safe identifiers",
            ));
            continue;
        }
        server_versions
            .entry(manifest.server.clone())
            .or_default()
            .insert(manifest.version.clone());
        for tool in manifest.tools {
            if !valid_identifier(&tool.name) {
                diagnostics.push(diag("invalid_tool_name", Some(&label), Some(&tool.name), "tool name must use ASCII letters, digits, dot, underscore, or hyphen and fit the name limit"));
                continue;
            }
            if tool.description.len() > MAX_SCHEMA_BYTES || !safe_schema(&tool.input_schema) {
                diagnostics.push(diag("invalid_input_schema", Some(&label), Some(&tool.name), "input_schema must be a bounded JSON object schema with object properties and valid required fields"));
                continue;
            }
            if !transport_safe(&tool.transport) {
                diagnostics.push(diag(
                    "unsafe_transport",
                    Some(&label),
                    Some(&tool.name),
                    "transport must use a safe stdio command or an HTTPS URL without credentials",
                ));
                continue;
            }
            let key = format!("{}.{}", manifest.server, tool.name);
            let shape = schema_shape(&tool.input_schema);
            if let Some((prior_label, prior_version, prior_shape)) = names.get(&key) {
                if prior_shape != &shape {
                    diagnostics.push(diag("incompatible_input_schema", Some(&label), Some(&tool.name), format!("{} conflicts with {}: same invocation name has a different input schema", label, prior_label)));
                } else if prior_version != &manifest.version {
                    diagnostics.push(diag(
                        "version_conflict",
                        Some(&label),
                        Some(&tool.name),
                        format!(
                            "server {} appears with versions {} and {}",
                            manifest.server, prior_version, manifest.version
                        ),
                    ));
                } else {
                    diagnostics.push(diag(
                        "ambiguous_invocation",
                        Some(&label),
                        Some(&tool.name),
                        format!("duplicate invocation identifier {key}"),
                    ));
                }
                continue;
            }
            names.insert(
                key.clone(),
                (label.clone(), manifest.version.clone(), shape),
            );
            invocations.push(Invocation {
                id: key,
                server: manifest.server.clone(),
                server_version: manifest.version.clone(),
                name: tool.name,
                description: tool.description,
                input_schema: tool.input_schema,
                transport: tool.transport,
            });
        }
    }
    for (server, versions) in &server_versions {
        if versions.len() > 1
            && !diagnostics
                .iter()
                .any(|d| d.code == "version_conflict" && d.message.contains(server))
        {
            diagnostics.push(diag(
                "version_conflict",
                None,
                None,
                format!(
                    "server {server} appears with multiple versions: {}",
                    versions.iter().cloned().collect::<Vec<_>>().join(", ")
                ),
            ));
        }
    }
    diagnostics.sort_by(|a, b| {
        (&a.code, &a.manifest, &a.tool, &a.message).cmp(&(
            &b.code,
            &b.manifest,
            &b.tool,
            &b.message,
        ))
    });
    if !diagnostics.is_empty() {
        return CompileOutput {
            catalog: None,
            diagnostics,
        };
    }
    invocations.sort_by(|a, b| a.id.cmp(&b.id));
    let bytes = serde_json::to_vec(&invocations).expect("serializing JSON values cannot fail");
    let digest = format!("sha256:{}", hex(&Sha256::digest(bytes)));
    CompileOutput {
        catalog: Some(Catalog {
            catalog_version: 1,
            digest,
            invocations,
        }),
        diagnostics,
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn manifest(version: &str, name: &str, schema: serde_json::Value) -> Manifest {
        Manifest {
            manifest_version: 1,
            server: "weather".into(),
            version: version.into(),
            tools: vec![Tool {
                name: name.into(),
                description: "forecast".into(),
                input_schema: schema,
                transport: Transport::Stdio {
                    command: "weatherd".into(),
                    args: vec![],
                },
            }],
        }
    }
    fn schema(field: &str) -> serde_json::Value {
        serde_json::json!({"type":"object","properties":{field:{"type":"string"}},"required":[field],"additionalProperties":false})
    }
    #[test]
    fn detects_schema_and_version_conflicts() {
        let result = compile(vec![
            ("a".into(), manifest("1", "forecast", schema("city"))),
            ("b".into(), manifest("2", "forecast", schema("zip"))),
        ]);
        assert!(result.catalog.is_none());
        assert!(result
            .diagnostics
            .iter()
            .any(|d| d.code == "incompatible_input_schema"));
        assert!(result
            .diagnostics
            .iter()
            .any(|d| d.code == "version_conflict"));
    }
    #[test]
    fn parser_rejects_unknown_versions_and_transport_urls_are_restricted() {
        assert!(parse_manifest(
            r#"{"manifest_version":2,"server":"x","version":"1","tools":[]}"#,
            "x"
        )
        .unwrap_err()
        .iter()
        .any(|d| d.code == "unsupported_manifest_version"));
        let mut m = manifest("1", "forecast", schema("city"));
        m.tools[0].transport = Transport::Http {
            url: "http://example.test".into(),
        };
        assert!(compile(vec![("x".into(), m)])
            .diagnostics
            .iter()
            .any(|d| d.code == "unsafe_transport"));
    }
    #[test]
    fn catalog_is_sorted_and_digest_is_stable() {
        let a = manifest("1", "zeta", schema("city"));
        let b = manifest("1", "alpha", schema("city"));
        let first = compile(vec![("b".into(), a.clone()), ("a".into(), b.clone())])
            .catalog
            .unwrap();
        let second = compile(vec![("a".into(), b), ("b".into(), a)])
            .catalog
            .unwrap();
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        assert_eq!(first.invocations[0].id, "weather.alpha");
    }
}
