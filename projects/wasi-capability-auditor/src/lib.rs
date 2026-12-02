//! Bounded WebAssembly core module WASI import inventory and capability policy audit.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs::File, io::Read, path::Path};
use thiserror::Error;
use wasmparser::{Encoding, Parser, Payload};

pub const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_IMPORTS: usize = 100_000;
pub const MAX_NAME_BYTES: usize = 4096;

#[derive(Debug, Error)]
pub enum AuditError {
    #[error("input exceeds configured byte limit ({limit})")]
    InputLimit { limit: usize },
    #[error("input is not a WebAssembly core module")]
    NotCoreModule,
    #[error("malformed WebAssembly at offset {offset}: {message}")]
    Malformed { offset: usize, message: String },
    #[error("import count exceeds configured limit ({limit})")]
    ImportLimit { limit: usize },
    #[error("import name exceeds configured byte limit ({limit})")]
    NameLimit { limit: usize },
    #[error("input I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits { pub input_bytes: usize, pub imports: usize, pub name_bytes: usize }
impl Default for Limits { fn default() -> Self { Self { input_bytes: MAX_INPUT_BYTES, imports: MAX_IMPORTS, name_bytes: MAX_NAME_BYTES } } }

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Policy {
    /// Exact import allowlist entries, expressed as `module::name`.
    pub allow_imports: Vec<String>,
    /// Capability names denied even when an import is allowlisted.
    pub deny_capabilities: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportFinding {
    pub module: String,
    pub name: String,
    pub kind: String,
    pub capabilities: Vec<String>,
    pub classification: String,
    pub allowed_by_policy: bool,
    pub denied_capabilities: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditReport {
    pub schema_version: u32,
    pub module: String,
    pub format: String,
    pub bytes: usize,
    pub imports: Vec<ImportFinding>,
    pub required_capabilities: Vec<String>,
    pub unused_grants: Vec<String>,
    pub findings: Vec<String>,
}

pub fn audit_path(path: &Path, limits: &Limits, policy: &Policy) -> Result<AuditReport, AuditError> {
    let cap = limits.input_bytes.saturating_add(1);
    let mut bytes = Vec::with_capacity(cap.min(64 * 1024));
    File::open(path)?.take(cap as u64).read_to_end(&mut bytes)?;
    if bytes.len() > limits.input_bytes { return Err(AuditError::InputLimit { limit: limits.input_bytes }); }
    audit_bytes(path.file_name().and_then(|s| s.to_str()).unwrap_or("<module>"), &bytes, limits, policy)
}

pub fn audit_bytes(module_name: &str, bytes: &[u8], limits: &Limits, policy: &Policy) -> Result<AuditReport, AuditError> {
    if bytes.len() > limits.input_bytes { return Err(AuditError::InputLimit { limit: limits.input_bytes }); }
    let mut seen_version = false;
    let mut imports = Vec::new();
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| AuditError::Malformed { offset: e.offset(), message: e.message().to_owned() })?;
        match payload {
            Payload::Version { encoding, .. } => {
                if encoding != Encoding::Module { return Err(AuditError::NotCoreModule); }
                seen_version = true;
            }
            Payload::ImportSection(section) => for entry in section {
                if imports.len() >= limits.imports { return Err(AuditError::ImportLimit { limit: limits.imports }); }
                let entry = entry.map_err(|e| AuditError::Malformed { offset: e.offset(), message: e.message().to_owned() })?;
                if entry.module.len() > limits.name_bytes || entry.name.len() > limits.name_bytes { return Err(AuditError::NameLimit { limit: limits.name_bytes }); }
                let kind = match entry.ty {
                    wasmparser::TypeRef::Func(_) => "function",
                    wasmparser::TypeRef::Table(_) => "table",
                    wasmparser::TypeRef::Memory(_) => "memory",
                    wasmparser::TypeRef::Global(_) => "global",
                    wasmparser::TypeRef::Tag(_) => "tag",
                };
                let (classification, capabilities) = classify(entry.module, entry.name, kind);
                imports.push(ImportFinding { module: entry.module.to_owned(), name: entry.name.to_owned(), kind: kind.into(), capabilities, classification: classification.into(), allowed_by_policy: false, denied_capabilities: Vec::new() });
            },
            _ => {}
        }
    }
    if !seen_version { return Err(AuditError::NotCoreModule); }
    imports.sort_by(|a,b| (&a.module,&a.name,&a.kind).cmp(&(&b.module,&b.name,&b.kind)));
    let allowed: BTreeSet<&str> = policy.allow_imports.iter().map(String::as_str).collect();
    let denied: BTreeSet<&str> = policy.deny_capabilities.iter().map(String::as_str).collect();
    let mut required = BTreeSet::new();
    let mut findings = BTreeSet::new();
    for import in &mut imports {
        let key = format!("{}::{}", import.module, import.name);
        import.allowed_by_policy = allowed.is_empty() || allowed.contains(key.as_str());
        for capability in &import.capabilities {
            required.insert(capability.clone());
            if denied.contains(capability.as_str()) { import.denied_capabilities.push(capability.clone()); }
        }
        import.denied_capabilities.sort();
        if !import.allowed_by_policy { findings.insert(format!("import_not_allowlisted:{key}")); }
        for capability in &import.denied_capabilities { findings.insert(format!("capability_denied:{capability}:{}::{}", import.module, import.name)); }
        if import.classification == "unknown" { findings.insert(format!("unknown_import:{key}")); }
        if import.classification == "unsupported" { findings.insert(format!("unsupported_import:{key}")); }
    }
    let used: BTreeSet<String> = imports.iter().filter(|i| i.allowed_by_policy).map(|i| format!("{}::{}",i.module,i.name)).collect();
    let unused_grants = allowed.iter().filter(|grant| !used.contains(**grant)).map(|s| (*s).to_owned()).collect::<Vec<_>>();
    for grant in &unused_grants { findings.insert(format!("unused_grant:{grant}")); }
    Ok(AuditReport { schema_version: 1, module: module_name.to_owned(), format: "wasm32-core-module".into(), bytes: bytes.len(), imports, required_capabilities: required.into_iter().collect(), unused_grants, findings: findings.into_iter().collect() })
}

fn classify(module: &str, name: &str, kind: &str) -> (&'static str, Vec<String>) {
    if kind != "function" { return ("unsupported", vec!["unsupported_imports".into()]); }
    let version = if module == "wasi_snapshot_preview1" { Some(1) } else if module == "wasi_unstable" { Some(0) } else if module.starts_with("wasi:") { Some(2) } else { None };
    let Some(version) = version else { return ("unknown", vec!["unknown_imports".into()]); };
    let cap = if version == 2 {
        let lower = format!("{module}/{name}").to_ascii_lowercase();
        if lower.contains("filesystem") || lower.contains("path-") || lower.contains("file-") { "filesystem" }
        else if lower.contains("clock") || lower.contains("monotonic") { "clock" }
        else if lower.contains("random") { "random" }
        else if lower.contains("process") || lower.contains("environment") || lower.contains("exit") { "process" }
        else if lower.contains("socket") || lower.contains("network") || lower.contains("tcp") || lower.contains("udp") { "network" }
        else { return ("unknown", vec!["unknown_imports".into()]); }
    } else {
        match name {
            "args_get"|"args_sizes_get"|"environ_get"|"environ_sizes_get"|"proc_exit"|"proc_raise"|"sched_yield" => "process",
            "clock_res_get"|"clock_time_get" => "clock",
            "random_get" => "random",
            "sock_accept"|"sock_recv"|"sock_send"|"sock_shutdown" => "network",
            "fd_advise"|"fd_allocate"|"fd_close"|"fd_datasync"|"fd_fdstat_get"|"fd_fdstat_set_flags"|"fd_fdstat_set_rights"|"fd_filestat_get"|"fd_filestat_set_size"|"fd_filestat_set_times"|"fd_pread"|"fd_prestat_get"|"fd_prestat_dir_name"|"fd_pwrite"|"fd_read"|"fd_readdir"|"fd_renumber"|"fd_seek"|"fd_sync"|"fd_tell"|"fd_write"|"path_create_directory"|"path_filestat_get"|"path_filestat_set_times"|"path_link"|"path_open"|"path_readlink"|"path_remove_directory"|"path_rename"|"path_symlink"|"path_unlink_file" => "filesystem",
            _ => return ("unknown", vec!["unknown_imports".into()]),
        }
    };
    ("known", vec![cap.into()])
}

#[cfg(test)]
mod tests {
    use super::*;
    fn leb(mut v: u32, out: &mut Vec<u8>) { loop { let b=(v&0x7f) as u8; v >>= 7; out.push(if v==0 {b} else {b|0x80}); if v==0 {break;} } }
    fn wasm_import(module: &str, name: &str) -> Vec<u8> {
        let mut section=Vec::new(); leb(1,&mut section); for s in [module,name] { leb(s.len() as u32,&mut section); section.extend_from_slice(s.as_bytes()); } section.push(0); leb(0,&mut section);
        let mut wasm=b"\0asm\x01\0\0\0".to_vec(); wasm.push(2); leb(section.len() as u32,&mut wasm); wasm.extend(section); wasm
    }
    #[test]
    fn versioned_classification_and_policy_are_deterministic() {
        let data=wasm_import("wasi_snapshot_preview1","path_open");
        let policy=Policy{allow_imports:vec!["wasi_snapshot_preview1::path_open".into(),"unused::grant".into()],deny_capabilities:vec!["filesystem".into()]};
        let report=audit_bytes("fixture.wasm",&data,&Limits::default(),&policy).unwrap();
        assert_eq!(report.required_capabilities,["filesystem"]);
        assert_eq!(report.findings,["capability_denied:filesystem:wasi_snapshot_preview1::path_open","unused_grant:unused::grant"]);
    }
    #[test]
    fn unknown_malformed_and_limits_are_reported() {
        let report=audit_bytes("x",&wasm_import("vendor","do_thing"),&Limits::default(),&Policy::default()).unwrap();
        assert!(report.findings.iter().any(|f| f.starts_with("unknown_import:")));
        assert!(matches!(audit_bytes("x",b"\0asm\x01\0",&Limits::default(),&Policy::default()),Err(AuditError::Malformed{..})));
        let limits=Limits { imports: 0, ..Limits::default() };
        assert!(matches!(audit_bytes("x",&wasm_import("wasi_snapshot_preview1","random_get"),&limits,&Policy::default()),Err(AuditError::ImportLimit{..})));
    }
    #[test]
    fn allowlist_reports_denied_import_and_unused_grant() {
        let policy=Policy{allow_imports:vec!["wasi_snapshot_preview1::clock_time_get".into()],deny_capabilities:vec![]};
        let report=audit_bytes("x",&wasm_import("wasi_snapshot_preview1","random_get"),&Limits::default(),&policy).unwrap();
        assert!(report.findings.iter().any(|f| f.starts_with("import_not_allowlisted:")));
        assert_eq!(report.unused_grants,["wasi_snapshot_preview1::clock_time_get"]);
    }
}
