//! Bounded inventory and policy evaluation for WebAssembly components.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs::File, io::Read, path::Path};
use thiserror::Error;
use wasmparser::{Encoding, Parser, Payload, ValidPayload, Validator};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Limits {
    pub input_bytes: usize,
    pub nesting_depth: usize,
    pub decoded_name_bytes: usize,
    pub interfaces: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            input_bytes: 16 * 1024 * 1024,
            nesting_depth: 32,
            decoded_name_bytes: 4096,
            interfaces: 4096,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    pub forbidden_import_prefixes: Vec<String>,
    pub max_imports: usize,
    pub max_exports: usize,
    pub require_exports: Vec<String>,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            forbidden_import_prefixes: vec![],
            max_imports: 64,
            max_exports: 256,
            require_exports: vec![],
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub kind: String,
    pub direction: String,
    pub detail: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Inventory {
    pub format: String,
    pub bytes: usize,
    pub imports: Vec<Interface>,
    pub exports: Vec<Interface>,
    pub diagnostics: Vec<Diagnostic>,
    pub policy_violations: Vec<Diagnostic>,
}
#[derive(Debug, Error)]
pub enum AuditError {
    #[error("input exceeds configured byte limit")]
    InputLimit,
    #[error("component nesting exceeds configured depth")]
    NestingLimit,
    #[error("decoded name exceeds configured byte limit")]
    NameLimit,
    #[error("component interface count exceeds configured limit")]
    InterfaceLimit,
    #[error("invalid WebAssembly component: {0}")]
    Parse(String),
    #[error("input is not a WebAssembly component")]
    NotComponent,
    #[error("input I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Read at most `input_bytes + 1` bytes, preventing unbounded allocation on hostile files.
pub fn audit_path(path: &Path, limits: &Limits, policy: &Policy) -> Result<Inventory, AuditError> {
    let file = File::open(path)?;
    let cap = limits.input_bytes.saturating_add(1);
    let mut bytes = Vec::with_capacity(cap.min(64 * 1024));
    file.take(cap as u64).read_to_end(&mut bytes)?;
    if bytes.len() > limits.input_bytes {
        return Err(AuditError::InputLimit);
    }
    audit_bytes(&bytes, limits, policy)
}

pub fn audit_bytes(
    bytes: &[u8],
    limits: &Limits,
    policy: &Policy,
) -> Result<Inventory, AuditError> {
    if bytes.len() > limits.input_bytes {
        return Err(AuditError::InputLimit);
    }
    let mut validator = Validator::new();
    let mut imports = Vec::new();
    let mut exports = Vec::new();
    let mut depth = 0usize;
    let mut is_component = false;
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| AuditError::Parse(e.to_string()))?;
        match payload {
            Payload::Version { encoding, .. } => {
                if depth == 0 {
                    is_component = encoding == Encoding::Component;
                }
                let result = validator
                    .payload(&payload)
                    .map_err(|e| AuditError::Parse(e.to_string()))?;
                if matches!(result, ValidPayload::Parser(_)) {
                    depth += 1;
                    if depth > limits.nesting_depth {
                        return Err(AuditError::NestingLimit);
                    }
                }
            }
            Payload::End(_) => {
                depth = depth.saturating_sub(1);
            }
            Payload::ComponentImportSection(reader) => {
                for item in reader {
                    let item = item.map_err(|e| AuditError::Parse(e.to_string()))?;
                    let name = item.name.0;
                    check_name(name, limits)?;
                    imports.push(Interface {
                        name: name.to_owned(),
                        kind: component_type_name(&item.ty),
                        direction: "import".into(),
                        detail: format!("{:?}", item.ty),
                    });
                }
            }
            Payload::ComponentExportSection(reader) => {
                for item in reader {
                    let item = item.map_err(|e| AuditError::Parse(e.to_string()))?;
                    let name = item.name.0;
                    check_name(name, limits)?;
                    exports.push(Interface {
                        name: name.to_owned(),
                        kind: format!("{:?}", item.kind).to_lowercase(),
                        direction: "export".into(),
                        detail: format!("index={}", item.index),
                    });
                }
            }
            _ => {
                validator
                    .payload(&payload)
                    .map_err(|e| AuditError::Parse(e.to_string()))?;
            }
        }
        if imports.len().saturating_add(exports.len()) > limits.interfaces {
            return Err(AuditError::InterfaceLimit);
        }
    }
    if !is_component {
        return Err(AuditError::NotComponent);
    }
    let mut policy_violations = Vec::new();
    if imports.len() > policy.max_imports {
        policy_violations.push(diag(
            "too_many_imports",
            format!(
                "{} imports exceed limit {}",
                imports.len(),
                policy.max_imports
            ),
        ));
    }
    if exports.len() > policy.max_exports {
        policy_violations.push(diag(
            "too_many_exports",
            format!(
                "{} exports exceed limit {}",
                exports.len(),
                policy.max_exports
            ),
        ));
    }
    for import in &imports {
        if policy
            .forbidden_import_prefixes
            .iter()
            .any(|prefix| import.name.starts_with(prefix))
        {
            policy_violations.push(diag(
                "forbidden_import",
                format!("import '{}' matches a forbidden prefix", import.name),
            ));
        }
    }
    let present: BTreeSet<&str> = exports.iter().map(|e| e.name.as_str()).collect();
    for required in &policy.require_exports {
        if !present.contains(required.as_str()) {
            policy_violations.push(diag(
                "missing_export",
                format!("required export '{}' is missing", required),
            ));
        }
    }
    policy_violations.sort_by(|a, b| (&a.code, &a.message).cmp(&(&b.code, &b.message)));
    Ok(Inventory {
        format: "webassembly_component".into(),
        bytes: bytes.len(),
        imports,
        exports,
        diagnostics: vec![],
        policy_violations,
    })
}
fn check_name(name: &str, limits: &Limits) -> Result<(), AuditError> {
    if name.len() > limits.decoded_name_bytes {
        Err(AuditError::NameLimit)
    } else {
        Ok(())
    }
}
fn diag(code: &str, message: String) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        message,
    }
}
fn component_type_name(ty: &wasmparser::ComponentTypeRef) -> String {
    match ty {
        wasmparser::ComponentTypeRef::Module(_) => "module",
        wasmparser::ComponentTypeRef::Func(_) => "func",
        wasmparser::ComponentTypeRef::Value(_) => "value",
        wasmparser::ComponentTypeRef::Type(_) => "type",
        wasmparser::ComponentTypeRef::Instance(_) => "instance",
        wasmparser::ComponentTypeRef::Component(_) => "component",
    }
    .into()
}
