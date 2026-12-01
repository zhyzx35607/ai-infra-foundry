use serde::Serialize;
use std::collections::BTreeMap;

const COMPONENT_VERSION: [u8; 4] = [0x0d, 0x00, 0x01, 0x00];
const CORE_VERSION: [u8; 4] = [0x01, 0x00, 0x00, 0x00];

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_sections: usize,
    pub max_items: usize,
    pub max_depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 16 * 1024 * 1024,
            max_sections: 4096,
            max_items: 100_000,
            max_depth: 32,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ParseError {
    pub code: String,
    pub offset: usize,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum EntityType {
    Func(String),
    Module(String),
    Value(String),
    Type(String),
    Instance(String),
    Component(String),
    Unknown(String),
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Import {
    pub name: String,
    pub ty: EntityType,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Export {
    pub name: String,
    pub ty: EntityType,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ComponentInterface {
    pub imports: Vec<Import>,
    pub exports: Vec<Export>,
    pub type_references: Vec<String>,
    pub adapters: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub severity: String,
    pub component: String,
    pub interface: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Graph {
    pub components: BTreeMap<String, ComponentInterface>,
    pub links: Vec<Link>,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Link {
    pub importer: String,
    pub interface: String,
    pub provider: String,
}

#[derive(Clone, Debug)]
struct Section<'a> {
    id: u8,
    payload: &'a [u8],
    offset: usize,
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
    base: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8], base: usize) -> Self {
        Self {
            bytes,
            pos: 0,
            base,
        }
    }
    fn error(&self, code: &str, message: impl Into<String>) -> ParseError {
        ParseError {
            code: code.into(),
            offset: self.base + self.pos,
            message: message.into(),
        }
    }
    fn byte(&mut self) -> Result<u8, ParseError> {
        let Some(&b) = self.bytes.get(self.pos) else {
            return Err(self.error("truncated", "unexpected end of binary"));
        };
        self.pos += 1;
        Ok(b)
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], ParseError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| self.error("length_overflow", "section length overflow"))?;
        if end > self.bytes.len() {
            return Err(self.error("truncated", "section extends beyond input"));
        }
        let out = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(out)
    }
    fn leb(&mut self) -> Result<u32, ParseError> {
        let start = self.pos;
        let mut result = 0u32;
        for i in 0..5 {
            let b = self.byte()?;
            if i == 4 && b & 0xf0 != 0 {
                return Err(self.error("invalid_leb", "u32 LEB128 overflows"));
            }
            result |= ((b & 0x7f) as u32) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(result);
            }
        }
        self.pos = start + 5;
        Err(self.error("invalid_leb", "unterminated u32 LEB128"))
    }
    fn name(&mut self) -> Result<String, ParseError> {
        let n = self.leb()? as usize;
        let bytes = self.take(n)?;
        String::from_utf8(bytes.to_vec())
            .map_err(|_| self.error("invalid_name", "name is not valid UTF-8"))
    }
    fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }
}

fn read_sections<'a>(bytes: &'a [u8], limits: &Limits) -> Result<Vec<Section<'a>>, ParseError> {
    if bytes.len() > limits.max_bytes {
        return Err(ParseError {
            code: "resource_limit".into(),
            offset: 0,
            message: format!("input exceeds {} byte limit", limits.max_bytes),
        });
    }
    if bytes.len() < 8 || &bytes[..4] != b"\0asm" {
        return Err(ParseError {
            code: "bad_magic".into(),
            offset: 0,
            message: "missing WebAssembly magic".into(),
        });
    }
    let version = &bytes[4..8];
    if version != COMPONENT_VERSION && version != CORE_VERSION {
        return Err(ParseError {
            code: "bad_version".into(),
            offset: 4,
            message: "unsupported WebAssembly version".into(),
        });
    }
    let mut r = Reader::new(&bytes[8..], 8);
    let mut sections = Vec::new();
    while r.remaining() > 0 {
        if sections.len() >= limits.max_sections {
            return Err(r.error("resource_limit", "section count exceeds configured limit"));
        }
        let id = r.byte()?;
        let len = r.leb()? as usize;
        let offset = r.base + r.pos;
        let payload = r.take(len)?;
        sections.push(Section {
            id,
            payload,
            offset,
        });
    }
    Ok(sections)
}

fn parse_component(bytes: &[u8], limits: &Limits) -> Result<ComponentInterface, ParseError> {
    let sections = read_sections(bytes, limits)?;
    let mut out = ComponentInterface {
        imports: Vec::new(),
        exports: Vec::new(),
        type_references: Vec::new(),
        adapters: Vec::new(),
    };
    let mut type_spaces: [Vec<EntityType>; 5] = std::array::from_fn(|_| Vec::new());
    let mut total = 0usize;
    for s in sections {
        let mut r = Reader::new(s.payload, s.offset);
        match s.id {
            // Component import section: vector of (name, component extern type).
            10 => {
                let n = r.leb()? as usize;
                total = total.saturating_add(n);
                check_items(total, limits, &r)?;
                for _ in 0..n {
                    let name = r.name()?;
                    let _ = r.byte()?;
                    let ty = parse_extern_type(&mut r)?;
                    let space = entity_space(&ty);
                    if let Some(space) = space {
                        type_spaces[space].push(ty.clone());
                    }
                    out.imports.push(Import { name, ty });
                }
            }
            // Component export section: vector of (name, sort, index, optional as-name).
            11 => {
                let n = r.leb()? as usize;
                total = total.saturating_add(n);
                check_items(total, limits, &r)?;
                for _ in 0..n {
                    let name = r.name()?;
                    let sort = r.byte()?;
                    let index = r.leb()?;
                    let ty = type_spaces
                        .get(sort as usize)
                        .and_then(|v| v.get(index as usize))
                        .cloned()
                        .unwrap_or_else(|| {
                            EntityType::Unknown(format!("{}#{}", sort_name(sort), index))
                        });
                    out.exports.push(Export { name, ty });
                    if r.remaining() > 0 {
                        let has_as_name = r.byte()?;
                        if has_as_name == 1 {
                            let _ = r.name()?;
                        } else if has_as_name != 0 {
                            return Err(
                                r.error("invalid_export", "export as-name flag must be 0 or 1")
                            );
                        }
                    }
                }
            }
            // Component type declarations are retained as normalized, bounded type summaries.
            7 => {
                let n = r.leb()? as usize;
                total = total.saturating_add(n);
                check_items(total, limits, &r)?;
                for i in 0..n {
                    let ty = parse_component_type(&mut r, limits, 0)?;
                    out.type_references
                        .push(format!("component-type-index:{i}:{ty}"));
                }
            }
            // Instance and alias declarations expose concrete adapter relationships.
            5 => {
                let n = r.leb()? as usize;
                total = total.saturating_add(n);
                check_items(total, limits, &r)?;
                for _ in 0..n {
                    let instance = r.byte()?;
                    let relation = match instance {
                        0 => {
                            let index = r.leb()?;
                            format!("instantiate-core-module:{index}")
                        }
                        1 => {
                            let n = r.leb()? as usize;
                            total = total.saturating_add(n);
                            check_items(total, limits, &r)?;
                            let mut args = Vec::with_capacity(n);
                            for _ in 0..n {
                                let name = r.name()?;
                                let kind = sort_name(r.byte()?);
                                let index = r.leb()?;
                                args.push(format!("{name}:{kind}#{index}"));
                            }
                            format!("instantiate-core-exports:{}", args.join(","))
                        }
                        _ => {
                            return Err(
                                r.error("invalid_instance", "unknown core instance encoding")
                            )
                        }
                    };
                    out.adapters.push(relation);
                }
            }
            8 => {
                let n = r.leb()? as usize;
                total = total.saturating_add(n);
                check_items(total, limits, &r)?;
                for _ in 0..n {
                    let component = r.byte()?;
                    let relation = match component {
                        0 => {
                            let index = r.leb()?;
                            format!("instantiate-component:{index}")
                        }
                        1 => {
                            let n = r.leb()? as usize;
                            total = total.saturating_add(n);
                            check_items(total, limits, &r)?;
                            let mut args = Vec::with_capacity(n);
                            for _ in 0..n {
                                let name = r.name()?;
                                let kind = sort_name(r.byte()?);
                                let index = r.leb()?;
                                args.push(format!("{name}:{kind}#{index}"));
                            }
                            format!("instantiate-component-exports:{}", args.join(","))
                        }
                        _ => {
                            return Err(
                                r.error("invalid_instance", "unknown component instance encoding")
                            )
                        }
                    };
                    out.adapters.push(relation);
                }
            }
            1..=4 | 6 | 9 | 12..=20 => {
                out.adapters.push(format!("section-{}", s.id));
            }
            _ => { /* custom and future sections remain opaque */ }
        }
        if r.remaining() != 0 && matches!(s.id, 7 | 11) {
            return Err(r.error(
                "section_trailing_bytes",
                format!("section {} has unconsumed bytes", s.id),
            ));
        }
    }
    Ok(out)
}

fn parse_component_type(
    r: &mut Reader<'_>,
    limits: &Limits,
    depth: usize,
) -> Result<String, ParseError> {
    if depth >= limits.max_depth {
        return Err(r.error(
            "resource_limit",
            "component type nesting exceeds configured limit",
        ));
    }
    let tag = r.byte()?;
    match tag {
        0x40 => {
            let n = r.leb()? as usize;
            check_items(n, limits, r)?;
            let mut fields = Vec::with_capacity(n);
            for _ in 0..n {
                let name = r.name()?;
                fields.push(format!("{name}:{:?}", parse_extern_type(r)?));
            }
            Ok(format!("function({})", fields.join(",")))
        }
        0x41 => {
            let n = r.leb()? as usize;
            check_items(n, limits, r)?;
            let mut fields = Vec::with_capacity(n);
            for _ in 0..n {
                let name = r.name()?;
                fields.push(format!("{name}:{:?}", parse_extern_type(r)?));
            }
            Ok(format!("instance({})", fields.join(",")))
        }
        0x42 => {
            let n = r.leb()? as usize;
            check_items(n, limits, r)?;
            let mut fields = Vec::with_capacity(n);
            for _ in 0..n {
                let name = r.name()?;
                fields.push(format!("{name}:{:?}", parse_extern_type(r)?));
            }
            Ok(format!("component({})", fields.join(",")))
        }
        _ => Err(r.error(
            "invalid_component_type",
            format!("unknown component type encoding {tag}"),
        )),
    }
}

fn check_items(total: usize, limits: &Limits, r: &Reader<'_>) -> Result<(), ParseError> {
    if total > limits.max_items {
        Err(r.error("resource_limit", "item count exceeds configured limit"))
    } else {
        Ok(())
    }
}

fn sort_name(sort: u8) -> &'static str {
    match sort {
        0 => "func",
        1 => "value",
        2 => "type",
        3 => "instance",
        4 => "component",
        _ => "unknown",
    }
}

fn entity_space(ty: &EntityType) -> Option<usize> {
    match ty {
        EntityType::Func(_) => Some(0),
        EntityType::Value(_) => Some(1),
        EntityType::Type(_) => Some(2),
        EntityType::Instance(_) => Some(3),
        EntityType::Component(_) => Some(4),
        EntityType::Module(_) | EntityType::Unknown(_) => None,
    }
}

fn parse_extern_type(r: &mut Reader<'_>) -> Result<EntityType, ParseError> {
    let tag = r.byte()?;
    let desc = match tag {
        0x00 => EntityType::Func(format!("type-index:{}", r.leb()?)),
        0x01 => EntityType::Module(format!("module-type-index:{}", r.leb()?)),
        0x02 => EntityType::Value(parse_value_type(r)?),
        0x03 => EntityType::Type(format!("type-index:{};bound:{}", r.leb()?, r.byte()?)),
        0x04 => EntityType::Instance(format!("type-index:{}", r.leb()?)),
        0x05 => EntityType::Component(format!("type-index:{}", r.leb()?)),
        _ => {
            return Err(r.error(
                "invalid_extern_type",
                format!("unknown component external type tag {tag}"),
            ))
        }
    };
    Ok(desc)
}

fn parse_value_type(r: &mut Reader<'_>) -> Result<String, ParseError> {
    let b = r.byte()?;
    Ok(match b {
        0x7f => "s32".into(),
        0x7e => "s64".into(),
        0x7d => "f32".into(),
        0x7c => "f64".into(),
        0x7b => "v128".into(),
        0x70 => "func-ref".into(),
        0x6f => "extern-ref".into(),
        0x00 => format!("type-index:{}", r.leb()?),
        _ => format!("unknown-0x{b:02x}"),
    })
}

pub fn inspect(bytes: &[u8], limits: &Limits) -> Result<ComponentInterface, ParseError> {
    parse_component(bytes, limits)
}

pub fn analyze(inputs: &BTreeMap<String, Vec<u8>>, limits: &Limits) -> (Graph, Vec<ParseError>) {
    let mut components = BTreeMap::new();
    let mut errors = Vec::new();
    for (name, bytes) in inputs {
        match parse_component(bytes, limits) {
            Ok(interface) => {
                components.insert(name.clone(), interface);
            }
            Err(mut error) => {
                error.message = format!("{name}: {}", error.message);
                errors.push(error);
            }
        }
    }
    let mut links = Vec::new();
    let mut findings = Vec::new();
    for (consumer, iface) in &components {
        for import in &iface.imports {
            let candidates: Vec<_> = components
                .iter()
                .filter(|(provider, p)| {
                    *provider != consumer && p.exports.iter().any(|e| e.name == import.name)
                })
                .collect();
            if candidates.is_empty() {
                findings.push(Finding {
                    code: "unresolved_import".into(),
                    severity: "error".into(),
                    component: consumer.clone(),
                    interface: import.name.clone(),
                    message: format!("no component exports `{}`", import.name),
                });
            } else {
                for (provider, p) in candidates {
                    let export = p.exports.iter().find(|e| e.name == import.name).unwrap();
                    if import.ty != export.ty {
                        findings.push(Finding {
                            code: "type_mismatch".into(),
                            severity: "error".into(),
                            component: consumer.clone(),
                            interface: import.name.clone(),
                            message: format!(
                                "import type {:?} differs from {} export type {:?}",
                                import.ty, provider, export.ty
                            ),
                        });
                    } else {
                        links.push(Link {
                            importer: consumer.clone(),
                            interface: import.name.clone(),
                            provider: provider.clone(),
                        });
                    }
                }
            }
        }
    }
    links.sort_by(|a, b| {
        (&a.importer, &a.interface, &a.provider).cmp(&(&b.importer, &b.interface, &b.provider))
    });
    findings.sort_by(|a, b| {
        (&a.component, &a.interface, &a.code, &a.message).cmp(&(
            &b.component,
            &b.interface,
            &b.code,
            &b.message,
        ))
    });
    (
        Graph {
            components,
            links,
            findings,
        },
        errors,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn component(import: Option<(&str, u8, u32)>, export: Option<(&str, u8, u32)>) -> Vec<u8> {
        let mut sections = Vec::new();
        let mut types: [Vec<u8>; 5] = std::array::from_fn(|_| Vec::new());
        if let Some((name, ty, idx)) = import {
            let mut p = vec![1, name.len() as u8];
            p.extend_from_slice(name.as_bytes());
            p.push(0);
            p.push(ty);
            let encoded = if ty == 0 {
                vec![0x00, idx as u8]
            } else if ty == 2 {
                vec![0x7f]
            } else {
                vec![idx as u8]
            };
            if ty <= 4 {
                types[ty as usize].push(ty);
                types[ty as usize].extend(encoded);
            }
            p.extend_from_slice(
                &types[ty as usize][types[ty as usize].len() - (if ty == 0 { 2 } else { 1 })..],
            );
            sections.extend([10, p.len() as u8]);
            sections.extend(p);
        }
        if let Some((name, sort, idx)) = export {
            let p = vec![1, name.len() as u8];
            let mut body = p;
            body.extend_from_slice(name.as_bytes());
            body.push(sort);
            body.push(idx as u8);
            body.push(0);
            sections.extend([11, body.len() as u8]);
            sections.extend(body);
        }
        let mut out = b"\0asm\x0d\0\x01\0".to_vec();
        out.extend(sections);
        out
    }
    fn section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
        out.push(id);
        out.push(payload.len() as u8);
        out.extend_from_slice(payload);
    }
    #[test]
    fn nested_types_and_instantiation_edges_are_extracted() {
        let mut bytes = b"\0asm\x0d\0\x01\0".to_vec();
        // One component type containing an instance with a function export.
        section(&mut bytes, 7, &[1, 0x41, 1, 1, b'f', 0, 0]);
        // One component instance instantiated from component index 2 with no args.
        section(&mut bytes, 8, &[1, 0, 2]);
        let mut inputs = BTreeMap::new();
        inputs.insert("nested".into(), bytes);
        let (graph, errors) = analyze(&inputs, &Limits::default());
        assert!(errors.is_empty(), "{errors:?}");
        let iface = &graph.components["nested"];
        assert_eq!(
            iface.type_references,
            ["component-type-index:0:instance(f:Func(\"type-index:0\"))"]
        );
        assert_eq!(iface.adapters, ["instantiate-component:2"]);
    }
    #[test]
    fn links_unresolved_and_type_mismatch_are_explicit() {
        let mut inputs = BTreeMap::new();
        inputs.insert("consumer".into(), component(Some(("api", 0, 0)), None));
        inputs.insert(
            "provider".into(),
            component(Some(("api", 0, 0)), Some(("api", 0, 0))),
        );
        inputs.insert("missing".into(), component(Some(("absent", 0, 0)), None));
        inputs.insert("empty".into(), b"\0asm\x0d\0\x01\0".to_vec());
        let (g, errors) = analyze(&inputs, &Limits::default());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(g.links.len(), 1);
        assert_eq!(g.findings[0].code, "unresolved_import");
        inputs.insert(
            "provider".into(),
            component(Some(("api", 2, 0)), Some(("api", 0, 0))),
        );
        let (g, _) = analyze(&inputs, &Limits::default());
        assert_eq!(
            g.findings
                .iter()
                .filter(|f| f.code == "type_mismatch")
                .count(),
            1
        );
    }
    #[test]
    fn truncation_and_limits_are_structured() {
        let e = inspect(b"\0asm\x0d\0\x01\0\x0a\x05\x01", &Limits::default()).unwrap_err();
        assert_eq!(e.code, "truncated");
        let l = Limits {
            max_bytes: 7,
            ..Limits::default()
        };
        assert_eq!(
            inspect(b"\0asm\x0d\0\x01\0", &l).unwrap_err().code,
            "resource_limit"
        );
    }
}
