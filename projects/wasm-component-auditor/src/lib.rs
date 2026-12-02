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
#[serde(default)]
pub struct Policy {
    pub forbidden_import_prefixes: Vec<String>,
    pub max_imports: usize,
    pub max_exports: usize,
    pub require_exports: Vec<String>,
    /// Interface-name prefixes forbidden on imports and exports.
    #[serde(default)]
    pub forbidden_interface_prefixes: Vec<String>,
    /// Required exact component function signatures, keyed by external name.
    #[serde(default)]
    pub expected_function_signatures: std::collections::BTreeMap<String, String>,
    /// Exact import names that are permitted. When set, every other import is denied.
    #[serde(default)]
    pub allowed_imports: Vec<String>,
    /// Exact import names that are denied in addition to forbidden prefixes.
    #[serde(default)]
    pub forbidden_imports: Vec<String>,
    /// Exact export names that are required to provide a compatible link.
    #[serde(default)]
    pub required_imports: Vec<String>,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            forbidden_import_prefixes: vec![],
            max_imports: 64,
            max_exports: 256,
            require_exports: vec![],
            forbidden_interface_prefixes: vec![],
            expected_function_signatures: Default::default(),
            allowed_imports: vec![],
            forbidden_imports: vec![],
            required_imports: vec![],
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
    pub schema_version: u32,
    pub format: String,
    pub bytes: usize,
    pub imports: Vec<Interface>,
    pub exports: Vec<Interface>,
    pub functions: Vec<FunctionSignature>,
    pub resources: Vec<Resource>,
    pub interface_shapes: Vec<InterfaceShape>,
    pub diagnostics: Vec<Diagnostic>,
    pub policy_violations: Vec<Diagnostic>,
    /// Required imports that are not provided by this component's exports.
    pub unresolved_links: Vec<String>,
}
/// A link between one component's import and another component's export.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ComponentLink {
    pub importer: String,
    pub import: String,
    pub provider: String,
    pub export: String,
    pub kind: String,
}
/// Result of resolving imports across a named set of component inventories.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompatibilityReport {
    pub schema_version: u32,
    pub links: Vec<ComponentLink>,
    pub unresolved_links: Vec<UnresolvedComponentLink>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnresolvedComponentLink {
    pub importer: String,
    pub import: String,
    pub kind: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FunctionSignature {
    pub name: String,
    pub direction: String,
    pub signature: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Resource {
    pub name: String,
    pub direction: String,
    pub type_index: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InterfaceShape {
    pub name: String,
    pub direction: String,
    pub shape: String,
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

/// Resolve component imports using same-name exports of the same external kind.
/// Self-links are included: a component may provide an interface it also imports.
pub fn check_compatibility(components: &[(String, Inventory)]) -> CompatibilityReport {
    let mut links = Vec::new();
    let mut unresolved_links = Vec::new();
    for (importer, inventory) in components {
        for import in &inventory.imports {
            if let Some((provider, export)) = components
                .iter()
                .flat_map(|(provider, inventory)| {
                    inventory
                        .exports
                        .iter()
                        .map(move |export| (provider, export))
                })
                .find(|(_, export)| export.name == import.name && export.kind == import.kind)
            {
                links.push(ComponentLink {
                    importer: importer.clone(),
                    import: import.name.clone(),
                    provider: provider.clone(),
                    export: export.name.clone(),
                    kind: import.kind.clone(),
                });
            } else {
                unresolved_links.push(UnresolvedComponentLink {
                    importer: importer.clone(),
                    import: import.name.clone(),
                    kind: import.kind.clone(),
                });
            }
        }
    }
    links.sort_by(|a, b| {
        (&a.importer, &a.import, &a.provider, &a.kind).cmp(&(
            &b.importer,
            &b.import,
            &b.provider,
            &b.kind,
        ))
    });
    unresolved_links
        .sort_by(|a, b| (&a.importer, &a.import, &a.kind).cmp(&(&b.importer, &b.import, &b.kind)));
    CompatibilityReport {
        schema_version: 1,
        links,
        unresolved_links,
    }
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
    let mut functions = Vec::new();
    let mut resources = Vec::new();
    let mut interface_shapes = Vec::new();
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
                validator
                    .payload(&Payload::ComponentImportSection(reader.clone()))
                    .map_err(|e| AuditError::Parse(e.to_string()))?;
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
                    if let wasmparser::ComponentTypeRef::Func(index) = item.ty {
                        if let Some(types) = validator.types(0) {
                            let id = types.component_function_at(index);
                            let ty = &types[id];
                            functions.push(FunctionSignature {
                                name: name.to_owned(),
                                direction: "import".into(),
                                signature: function_signature(ty),
                            });
                        }
                    }
                    if let wasmparser::ComponentTypeRef::Type(wasmparser::TypeBounds::Eq(index)) =
                        item.ty
                    {
                        if validator.types(0).is_some_and(|types| {
                            matches!(
                                types.component_any_type_at(index),
                                wasmparser::component_types::ComponentAnyTypeId::Resource(_)
                            )
                        }) {
                            resources.push(Resource {
                                name: name.to_owned(),
                                direction: "import".into(),
                                type_index: index,
                            });
                        }
                    }
                    interface_shapes.push(InterfaceShape {
                        name: name.to_owned(),
                        direction: "import".into(),
                        shape: format!("{}:{:?}", component_type_name(&item.ty), item.ty),
                    });
                }
            }
            Payload::ComponentExportSection(reader) => {
                validator
                    .payload(&Payload::ComponentExportSection(reader.clone()))
                    .map_err(|e| AuditError::Parse(e.to_string()))?;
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
                    if item.kind == wasmparser::ComponentExternalKind::Func {
                        if let Some(types) = validator.types(0) {
                            let id = types.component_function_at(item.index);
                            let ty = &types[id];
                            functions.push(FunctionSignature {
                                name: name.to_owned(),
                                direction: "export".into(),
                                signature: function_signature(ty),
                            });
                        }
                    }
                    if item.kind == wasmparser::ComponentExternalKind::Type
                        && validator.types(0).is_some_and(|types| {
                            matches!(
                                types.component_any_type_at(item.index),
                                wasmparser::component_types::ComponentAnyTypeId::Resource(_)
                            )
                        })
                    {
                        resources.push(Resource {
                            name: name.to_owned(),
                            direction: "export".into(),
                            type_index: item.index,
                        });
                    }
                    interface_shapes.push(InterfaceShape {
                        name: name.to_owned(),
                        direction: "export".into(),
                        shape: format!(
                            "{}:index={}",
                            format!("{:?}", item.kind).to_lowercase(),
                            item.index
                        ),
                    });
                }
            }
            Payload::ImportSection(reader) => {
                validator
                    .payload(&Payload::ImportSection(reader.clone()))
                    .map_err(|e| AuditError::Parse(e.to_string()))?;
                for item in reader {
                    let item = item.map_err(|e| AuditError::Parse(e.to_string()))?;
                    check_name(item.module, limits)?;
                    check_name(item.name, limits)?;
                    let name = format!("{}::{}", item.module, item.name);
                    imports.push(Interface {
                        name: name.clone(),
                        kind: format!("{:?}", item.ty).to_lowercase(),
                        direction: "import".into(),
                        detail: "core_module".into(),
                    });
                    interface_shapes.push(InterfaceShape {
                        name,
                        direction: "import".into(),
                        shape: format!("core:{:?}", item.ty),
                    });
                }
            }
            Payload::ExportSection(reader) => {
                validator
                    .payload(&Payload::ExportSection(reader.clone()))
                    .map_err(|e| AuditError::Parse(e.to_string()))?;
                for item in reader {
                    let item = item.map_err(|e| AuditError::Parse(e.to_string()))?;
                    check_name(item.name, limits)?;
                    let kind = format!("{:?}", item.kind).to_lowercase();
                    exports.push(Interface {
                        name: item.name.to_owned(),
                        kind: kind.clone(),
                        direction: "export".into(),
                        detail: format!("core_module:index={}", item.index),
                    });
                    interface_shapes.push(InterfaceShape {
                        name: item.name.to_owned(),
                        direction: "export".into(),
                        shape: format!("core:{kind}:index={}", item.index),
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
    let provided: BTreeSet<&str> = exports.iter().map(|e| e.name.as_str()).collect();
    let unresolved_links = policy
        .required_imports
        .iter()
        .filter(|name| !provided.contains(name.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    for name in &unresolved_links {
        policy_violations.push(diag(
            "unresolved_link",
            format!("required import '{}' has no matching export", name),
        ));
    }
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
        if !policy.allowed_imports.is_empty() && !policy.allowed_imports.contains(&import.name) {
            policy_violations.push(diag(
                "import_not_allowed",
                format!("import '{}' is not allowlisted", import.name),
            ));
        }
        if policy.forbidden_imports.contains(&import.name) {
            policy_violations.push(diag(
                "forbidden_import",
                format!("import '{}' is explicitly denied", import.name),
            ));
        }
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
    for interface in imports.iter().chain(exports.iter()) {
        if policy
            .forbidden_interface_prefixes
            .iter()
            .any(|prefix| interface.name.starts_with(prefix))
        {
            policy_violations.push(diag(
                "forbidden_interface",
                format!("interface '{}' matches a forbidden prefix", interface.name),
            ));
        }
    }
    for (name, expected) in &policy.expected_function_signatures {
        match functions.iter().find(|function| function.name == *name) {
            Some(actual) if &actual.signature == expected => {}
            Some(actual) => policy_violations.push(diag(
                "function_signature_mismatch",
                format!(
                    "function '{}' has signature '{}', expected '{}'",
                    name, actual.signature, expected
                ),
            )),
            None => policy_violations.push(diag(
                "missing_function_signature",
                format!("required function '{}' is missing", name),
            )),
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
    functions.sort_by(|a, b| (&a.direction, &a.name).cmp(&(&b.direction, &b.name)));
    resources.sort_by(|a, b| {
        (&a.direction, &a.name, a.type_index).cmp(&(&b.direction, &b.name, b.type_index))
    });
    interface_shapes
        .sort_by(|a, b| (&a.direction, &a.name, &a.shape).cmp(&(&b.direction, &b.name, &b.shape)));
    imports.sort_by(|a, b| {
        (&a.direction, &a.name, &a.kind, &a.detail).cmp(&(
            &b.direction,
            &b.name,
            &b.kind,
            &b.detail,
        ))
    });
    exports.sort_by(|a, b| {
        (&a.direction, &a.name, &a.kind, &a.detail).cmp(&(
            &b.direction,
            &b.name,
            &b.kind,
            &b.detail,
        ))
    });
    Ok(Inventory {
        schema_version: 1,
        format: "webassembly_component".into(),
        bytes: bytes.len(),
        imports,
        exports,
        functions,
        resources,
        interface_shapes,
        diagnostics: vec![],
        policy_violations,
        unresolved_links,
    })
}
fn function_signature(ty: &wasmparser::component_types::ComponentFuncType) -> String {
    let params = ty
        .params
        .iter()
        .map(|(name, value)| format!("{name}:{}", value_type(value)))
        .collect::<Vec<_>>()
        .join(",");
    let result = ty
        .result
        .map(|value| value_type(&value))
        .unwrap_or_else(|| "()".into());
    format!("({params})->{result}")
}
fn value_type(ty: &wasmparser::component_types::ComponentValType) -> String {
    match ty {
        wasmparser::component_types::ComponentValType::Primitive(ty) => {
            format!("{ty:?}").to_lowercase()
        }
        wasmparser::component_types::ComponentValType::Type(index) => format!("type#{index:?}"),
    }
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
