//! Bounded static WebAssembly core module sandbox policy auditing.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs::File, io::Read, path::Path};
use thiserror::Error;
use wasmparser::{Encoding, Parser, Payload, TypeRef};

pub const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 100_000;
pub const MAX_NAME_BYTES: usize = 4096;

#[derive(Debug, Error)]
pub enum AuditError {
    #[error("input exceeds configured byte limit ({limit})")]
    InputLimit { limit: usize },
    #[error("module is not a WebAssembly core module")]
    NotCoreModule,
    #[error("malformed WebAssembly at offset {offset}: {message}")]
    Malformed { offset: usize, message: String },
    #[error("module exceeds configured entry limit ({limit})")]
    EntryLimit { limit: usize },
    #[error("module name exceeds configured byte limit ({limit})")]
    NameLimit { limit: usize },
    #[error("invalid policy: {0}")]
    InvalidPolicy(String),
    #[error("input I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub input_bytes: usize,
    pub entries: usize,
    pub name_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            input_bytes: MAX_INPUT_BYTES,
            entries: MAX_ENTRIES,
            name_bytes: MAX_NAME_BYTES,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// Exact `module::name` import allowlist. Empty means no imports are allowed.
    pub allow_imports: Vec<String>,
    /// Capability labels rejected irrespective of import allowlisting.
    pub forbidden_capabilities: Vec<String>,
    /// Maximum pages (64 KiB each), applied to defined and imported memories.
    pub max_memory_pages: Option<u64>,
    /// Maximum elements, applied to defined and imported tables.
    pub max_table_elements: Option<u64>,
    /// Feature names forbidden in the module (`multi_memory`, `memory64`, `threads`, `exceptions`, `simd`, `relaxed_simd`, `tail_call`, `reference_types`, `gc`, `component_model`, `function_references`, `extended_const`, `memory_control`).
    pub forbidden_features: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Finding {
    pub rule_id: String,
    pub severity: String,
    pub offset: usize,
    pub subject: String,
    pub message: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Import {
    pub module: String,
    pub name: String,
    pub kind: String,
    pub offset: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Resource {
    pub kind: String,
    pub initial: u64,
    pub maximum: Option<u64>,
    pub shared: bool,
    pub memory64: bool,
    pub offset: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditReport {
    pub schema_version: u32,
    pub module: String,
    pub bytes: usize,
    pub imports: Vec<Import>,
    pub memories: Vec<Resource>,
    pub tables: Vec<Resource>,
    pub enabled_features: Vec<String>,
    pub findings: Vec<Finding>,
}

pub fn read_policy(path: &Path, max_bytes: usize) -> Result<Policy, AuditError> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(max_bytes.saturating_add(1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(AuditError::InputLimit { limit: max_bytes });
    }
    let policy: Policy =
        serde_json::from_slice(&bytes).map_err(|e| AuditError::InvalidPolicy(e.to_string()))?;
    validate_policy(&policy)?;
    Ok(policy)
}
fn validate_policy(policy: &Policy) -> Result<(), AuditError> {
    for (label, values) in [
        ("allow_imports", &policy.allow_imports),
        ("forbidden_capabilities", &policy.forbidden_capabilities),
        ("forbidden_features", &policy.forbidden_features),
    ] {
        let mut seen = BTreeSet::new();
        if values
            .iter()
            .any(|s| s.trim().is_empty() || !seen.insert(s))
        {
            return Err(AuditError::InvalidPolicy(format!(
                "{label} entries must be nonempty and unique"
            )));
        }
    }
    Ok(())
}
pub fn audit_path(
    path: &Path,
    limits: &Limits,
    policy: &Policy,
) -> Result<AuditReport, AuditError> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limits.input_bytes.saturating_add(1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limits.input_bytes {
        return Err(AuditError::InputLimit {
            limit: limits.input_bytes,
        });
    }
    audit_bytes(
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("<module>"),
        &bytes,
        limits,
        policy,
    )
}

pub fn audit_bytes(
    module: &str,
    bytes: &[u8],
    limits: &Limits,
    policy: &Policy,
) -> Result<AuditReport, AuditError> {
    validate_policy(policy)?;
    if bytes.len() > limits.input_bytes {
        return Err(AuditError::InputLimit {
            limit: limits.input_bytes,
        });
    }
    let mut seen = false;
    let mut imports = Vec::new();
    let mut memories = Vec::new();
    let mut tables = Vec::new();
    let mut findings = Vec::new();
    let mut detected_features = Vec::new();
    let mut count = 0usize;
    for item in Parser::new(0).parse_all(bytes) {
        let payload = item.map_err(|e| AuditError::Malformed {
            offset: e.offset(),
            message: e.message().to_owned(),
        })?;
        match payload {
            Payload::Version { encoding, .. } => {
                if encoding != Encoding::Module {
                    return Err(AuditError::NotCoreModule);
                }
                seen = true;
            }
            Payload::ImportSection(s) => {
                for item in s.into_iter_with_offsets() {
                    count += 1;
                    if count > limits.entries {
                        return Err(AuditError::EntryLimit {
                            limit: limits.entries,
                        });
                    }
                    let (offset, i) = item.map_err(|e| AuditError::Malformed {
                        offset: e.offset(),
                        message: e.message().to_owned(),
                    })?;
                    if i.module.len() > limits.name_bytes || i.name.len() > limits.name_bytes {
                        return Err(AuditError::NameLimit {
                            limit: limits.name_bytes,
                        });
                    }
                    imports.push(Import {
                        module: i.module.into(),
                        name: i.name.into(),
                        kind: match i.ty {
                            TypeRef::Func(_) => "function",
                            TypeRef::Table(_) => "table",
                            TypeRef::Memory(_) => "memory",
                            TypeRef::Global(_) => "global",
                            TypeRef::Tag(_) => "tag",
                        }
                        .into(),
                        offset,
                    });
                    match i.ty {
                        TypeRef::Memory(m) => memories.push(resource(
                            "imported_memory",
                            m.initial,
                            m.maximum,
                            m.shared,
                            m.memory64,
                            offset,
                        )),
                        TypeRef::Table(t) => tables.push(resource(
                            "imported_table",
                            t.initial,
                            t.maximum,
                            false,
                            false,
                            offset,
                        )),
                        _ => {}
                    }
                }
            }
            Payload::MemorySection(s) => {
                for item in s.into_iter_with_offsets() {
                    count += 1;
                    if count > limits.entries {
                        return Err(AuditError::EntryLimit {
                            limit: limits.entries,
                        });
                    }
                    let (offset, m) = item.map_err(|e| AuditError::Malformed {
                        offset: e.offset(),
                        message: e.message().to_owned(),
                    })?;
                    memories.push(resource(
                        "memory", m.initial, m.maximum, m.shared, m.memory64, offset,
                    ));
                }
            }
            Payload::TableSection(s) => {
                for item in s.into_iter_with_offsets() {
                    count += 1;
                    if count > limits.entries {
                        return Err(AuditError::EntryLimit {
                            limit: limits.entries,
                        });
                    }
                    let (offset, t) = item.map_err(|e| AuditError::Malformed {
                        offset: e.offset(),
                        message: e.message().to_owned(),
                    })?;
                    tables.push(resource(
                        "table",
                        t.ty.initial,
                        t.ty.maximum,
                        false,
                        false,
                        offset,
                    ));
                }
            }
            Payload::CustomSection(s) if s.name() == "target_features" => {
                for feature in parse_target_features(s.data(), s.data_offset())? {
                    if feature.starts_with('+') || feature.starts_with('!') {
                        let name = feature[1..].to_owned();
                        if !name.is_empty() {
                            detected_features.push((name, s.data_offset()));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if !seen {
        return Err(AuditError::NotCoreModule);
    }
    let allowed: BTreeSet<&str> = policy.allow_imports.iter().map(String::as_str).collect();
    let forbidden_caps: BTreeSet<&str> = policy
        .forbidden_capabilities
        .iter()
        .map(String::as_str)
        .collect();
    for i in &imports {
        let key = format!("{}::{}", i.module, i.name);
        if !allowed.contains(key.as_str()) {
            findings.push(finding(
                "IMPORT_NOT_ALLOWED",
                "error",
                i.offset,
                &key,
                "import is not present in the policy allowlist",
            ));
        }
        let cap = capability(&i.module, &i.name);
        if forbidden_caps.contains(cap) {
            findings.push(finding(
                "FORBIDDEN_CAPABILITY",
                "error",
                i.offset,
                &key,
                &format!("capability '{cap}' is forbidden"),
            ));
        }
    }
    for r in &memories {
        if let Some(max) = policy.max_memory_pages {
            if r.initial > max || r.maximum.is_some_and(|v| v > max) {
                findings.push(finding(
                    "MEMORY_LIMIT_EXCEEDED",
                    "error",
                    r.offset,
                    &r.kind,
                    &format!("memory initial/maximum exceeds {max} pages"),
                ));
            }
        }
    }
    for r in &tables {
        if let Some(max) = policy.max_table_elements {
            if r.initial > max || r.maximum.is_some_and(|v| v > max) {
                findings.push(finding(
                    "TABLE_LIMIT_EXCEEDED",
                    "error",
                    r.offset,
                    &r.kind,
                    &format!("table initial/maximum exceeds {max} elements"),
                ));
            }
        }
    }
    let mut feature_offsets = detected_features;
    for m in &memories {
        if m.shared {
            feature_offsets.push(("threads".to_owned(), m.offset));
        }
        if m.memory64 {
            feature_offsets.push(("memory64".to_owned(), m.offset));
        }
    }
    // wasmparser validates and identifies proposal use from actual sections and operators.
    let mut validator = wasmparser::Validator::new();
    if let Err(e) = validator.validate_all(bytes) {
        return Err(AuditError::Malformed {
            offset: e.offset(),
            message: e.message().to_owned(),
        });
    }
    // Structural feature use is reflected by validated memory types; target_features
    // custom metadata supplies the toolchain's explicit proposal declarations.
    feature_offsets.sort();
    feature_offsets.dedup_by(|a, b| a.0 == b.0);
    for (f, offset) in &feature_offsets {
        if policy.forbidden_features.contains(f) {
            findings.push(finding(
                "FORBIDDEN_FEATURE",
                "error",
                *offset,
                f,
                &format!("feature '{f}' is forbidden"),
            ));
        }
    }
    findings.sort_by(|a, b| {
        (&a.offset, &a.rule_id, &a.subject, &a.message)
            .cmp(&(&b.offset, &b.rule_id, &b.subject, &b.message))
    });
    imports.sort_by(|a, b| {
        (&a.module, &a.name, &a.kind, &a.offset).cmp(&(&b.module, &b.name, &b.kind, &b.offset))
    });
    Ok(AuditReport {
        schema_version: 1,
        module: module.into(),
        bytes: bytes.len(),
        imports,
        memories,
        tables,
        enabled_features: feature_offsets.into_iter().map(|(name, _)| name).collect(),
        findings,
    })
}
fn resource(
    kind: &str,
    initial: u64,
    maximum: Option<u64>,
    shared: bool,
    memory64: bool,
    offset: usize,
) -> Resource {
    Resource {
        kind: kind.into(),
        initial,
        maximum,
        shared,
        memory64,
        offset,
    }
}
fn finding(rule: &str, severity: &str, offset: usize, subject: &str, message: &str) -> Finding {
    Finding {
        rule_id: rule.into(),
        severity: severity.into(),
        offset,
        subject: subject.into(),
        message: message.into(),
    }
}
fn capability(module: &str, name: &str) -> &'static str {
    let text = format!("{module}/{name}").to_ascii_lowercase();
    if text.contains("sock")
        || text.contains("network")
        || text.contains("tcp")
        || text.contains("udp")
    {
        "network"
    } else if text.contains("path") || text.contains("fd_") || text.contains("filesystem") {
        "filesystem"
    } else if text.contains("random") {
        "random"
    } else if text.contains("clock") {
        "clock"
    } else if text.contains("proc") || text.contains("environ") || text.contains("args") {
        "process"
    } else {
        "unknown"
    }
}
fn parse_target_features(data: &[u8], base: usize) -> Result<Vec<String>, AuditError> {
    fn malformed(at: usize, message: &str) -> AuditError {
        AuditError::Malformed {
            offset: at,
            message: message.into(),
        }
    }
    fn leb(data: &[u8], pos: &mut usize, base: usize) -> Result<u32, AuditError> {
        let start = *pos;
        let mut value = 0u32;
        for shift in (0..35).step_by(7) {
            let byte = *data
                .get(*pos)
                .ok_or_else(|| malformed(base + *pos, "truncated target_features LEB"))?;
            *pos += 1;
            if shift == 28 && byte & 0xf0 != 0 {
                return Err(malformed(base + start, "target_features LEB overflow"));
            }
            value |= u32::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(malformed(base + start, "target_features LEB overflow"))
    }
    let mut pos = 0;
    let count = leb(data, &mut pos, base)? as usize;
    if count > MAX_ENTRIES {
        return Err(AuditError::EntryLimit { limit: MAX_ENTRIES });
    }
    let mut features = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let at = pos;
        let prefix = *data
            .get(pos)
            .ok_or_else(|| malformed(base + pos, "truncated target_features prefix"))?;
        pos += 1;
        if !matches!(prefix, b'+' | b'-' | b'!') {
            return Err(malformed(base + at, "invalid target_features prefix"));
        }
        let len = leb(data, &mut pos, base)? as usize;
        let end = pos
            .checked_add(len)
            .filter(|end| *end <= data.len())
            .ok_or_else(|| malformed(base + pos, "truncated target_features name"))?;
        let name = std::str::from_utf8(&data[pos..end])
            .map_err(|_| malformed(base + pos, "target_features name is not UTF-8"))?;
        features.push(format!("{}{}", prefix as char, name));
        pos = end;
    }
    if pos != data.len() {
        return Err(malformed(base + pos, "trailing target_features bytes"));
    }
    Ok(features)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn leb(mut v: u32, o: &mut Vec<u8>) {
        loop {
            let b = (v & 127) as u8;
            v >>= 7;
            o.push(if v == 0 { b } else { b | 128 });
            if v == 0 {
                break;
            }
        }
    }
    fn module(section_id: u8, body: &[u8]) -> Vec<u8> {
        let mut v = b"\0asm\x01\0\0\0".to_vec();
        v.push(section_id);
        leb(body.len() as u32, &mut v);
        v.extend(body);
        v
    }
    #[test]
    fn catches_import_and_memory_limits_with_stable_offsets() {
        let data = module(5, &[1, 1, 1, 2]);
        let policy = Policy {
            max_memory_pages: Some(1),
            ..Policy::default()
        };
        let a = audit_bytes("m", &data, &Limits::default(), &policy).unwrap();
        let b = audit_bytes("m", &data, &Limits::default(), &policy).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.findings[0].rule_id, "MEMORY_LIMIT_EXCEEDED");
        assert!(a.findings[0].offset > 8);
    }
    #[test]
    fn rejects_malformed_and_bounded_inputs() {
        assert!(matches!(
            audit_bytes("x", b"\0asm\x01\0", &Limits::default(), &Policy::default()),
            Err(AuditError::Malformed { .. })
        ));
        let l = Limits {
            input_bytes: 4,
            ..Limits::default()
        };
        assert!(matches!(
            audit_bytes("x", b"12345", &l, &Policy::default()),
            Err(AuditError::InputLimit { .. })
        ));
    }
    #[test]
    fn disallowed_import_has_rule_offset() {
        let mut d = b"\0asm\x01\0\0\0".to_vec();
        d.extend(module(1, &[1, 0x60, 0, 0])[8..].iter());
        d.extend(module(2, &[1, 1, b'm', 1, b'f', 0, 0])[8..].iter());
        let r = audit_bytes("x", &d, &Limits::default(), &Policy::default()).unwrap();
        assert_eq!(r.findings[0].rule_id, "IMPORT_NOT_ALLOWED");
        assert!(r.findings[0].offset >= 10);
    }

    #[test]
    fn reads_declared_features_and_applies_policy() {
        let mut custom = vec![15];
        custom.extend_from_slice(b"target_features");
        custom.extend_from_slice(&[1, b'+', 4]);
        custom.extend_from_slice(b"simd");
        let data = module(0, &custom);
        let policy = Policy {
            forbidden_features: vec!["simd".into()],
            ..Policy::default()
        };
        let report = audit_bytes("features", &data, &Limits::default(), &policy).unwrap();
        assert_eq!(report.enabled_features, ["simd"]);
        assert_eq!(report.findings[0].rule_id, "FORBIDDEN_FEATURE");
    }
}
