use serde::Serialize;
use std::collections::HashMap;

const MAX_SECTIONS: usize = 65_536;
const MAX_DEFAULT_RECORDS: usize = 2_000_000;

#[derive(Clone, Copy)]
enum Endian {
    Little,
    Big,
}
impl Endian {
    fn u16(self, b: &[u8]) -> u16 {
        match self {
            Self::Little => u16::from_le_bytes([b[0], b[1]]),
            Self::Big => u16::from_be_bytes([b[0], b[1]]),
        }
    }
    fn u32(self, b: &[u8]) -> u32 {
        let a = [b[0], b[1], b[2], b[3]];
        match self {
            Self::Little => u32::from_le_bytes(a),
            Self::Big => u32::from_be_bytes(a),
        }
    }
    fn u64(self, b: &[u8]) -> u64 {
        let a = [b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]];
        match self {
            Self::Little => u64::from_le_bytes(a),
            Self::Big => u64::from_be_bytes(a),
        }
    }
}
fn range(data: &[u8], off: u64, len: u64) -> Option<&[u8]> {
    let start = usize::try_from(off).ok()?;
    let n = usize::try_from(len).ok()?;
    data.get(start..start.checked_add(n)?)
}
#[derive(Serialize)]
pub struct Diagnostic {
    pub code: &'static str,
    pub message: String,
    pub section: Option<usize>,
    pub offset: Option<u64>,
}
#[derive(Serialize)]
pub struct Section {
    pub index: usize,
    pub name: String,
    pub section_type: u32,
    pub offset: u64,
    pub size: u64,
}
#[derive(Serialize)]
pub struct Symbol {
    pub table_section: usize,
    pub index: usize,
    pub name: String,
    pub value: u64,
    pub size: u64,
    pub binding: u8,
    pub symbol_type: u8,
    pub section_index: u16,
}
#[derive(Serialize)]
pub struct Relocation {
    pub section: usize,
    pub record_file_offset: u64,
    pub offset: u64,
    pub relocation_type: u32,
    pub symbol_index: usize,
    pub symbol: Option<String>,
    pub resolved: bool,
    pub architecture: String,
    pub kind: String,
    pub status: String,
    pub severity: String,
}
#[derive(Serialize)]
pub struct Report {
    pub class: String,
    pub endian: String,
    pub machine: u16,
    pub sections: Vec<Section>,
    pub symbols: Vec<Symbol>,
    pub relocations: Vec<Relocation>,
    pub dynamic_dependencies: Vec<String>,
    pub dynamic_entries: Vec<DynamicEntry>,
    pub diagnostics: Vec<Diagnostic>,
    pub summary: Summary,
}
#[derive(Serialize, Default)]
pub struct Summary {
    pub relocation_count: usize,
    pub resolved: usize,
    pub unresolved: usize,
    pub unsupported: usize,
    pub weak_bindings: usize,
    pub dynamic_relocation_count: usize,
    pub dynamic_relocation_by_type: std::collections::BTreeMap<String, usize>,
    pub by_type: std::collections::BTreeMap<String, usize>,
    pub by_severity: std::collections::BTreeMap<String, usize>,
}
#[derive(Serialize)]
pub struct DynamicEntry {
    pub section: usize,
    pub file_offset: u64,
    pub tag: i64,
    pub value: u64,
    pub string: Option<String>,
}
fn diag(
    out: &mut Vec<Diagnostic>,
    code: &'static str,
    message: impl Into<String>,
    section: Option<usize>,
    offset: Option<u64>,
) {
    out.push(Diagnostic {
        code,
        message: message.into(),
        section,
        offset,
    });
}
fn cstr(data: &[u8], off: usize) -> String {
    let Some(t) = data.get(off..) else {
        return String::new();
    };
    let end = t.iter().position(|x| *x == 0).unwrap_or(t.len());
    String::from_utf8_lossy(&t[..end]).into_owned()
}
#[derive(Clone)]
struct Sh {
    name: u32,
    typ: u32,
    off: u64,
    size: u64,
    link: u32,
    info: u32,
    entsize: u64,
}

pub fn inspect(data: &[u8]) -> Report {
    inspect_with_limits(data, MAX_DEFAULT_RECORDS)
}

pub fn inspect_with_limits(data: &[u8], max_records: usize) -> Report {
    inspect_with_limits_and_sections(data, max_records, MAX_SECTIONS)
}
pub fn inspect_with_limits_and_sections(
    data: &[u8],
    max_records: usize,
    max_sections: usize,
) -> Report {
    let mut diagnostics = Vec::new();
    let empty = || Report {
        class: "unknown".into(),
        endian: "unknown".into(),
        machine: 0,
        sections: vec![],
        symbols: vec![],
        relocations: vec![],
        dynamic_dependencies: vec![],
        dynamic_entries: vec![],
        diagnostics: vec![],
        summary: Summary::default(),
    };
    if data.len() < 4 {
        diag(
            &mut diagnostics,
            "truncated_header",
            "ELF identification is truncated",
            None,
            Some(data.len() as u64),
        );
        let mut r = empty();
        r.diagnostics = diagnostics;
        return r;
    }
    if &data[..4] != b"\x7fELF" {
        diag(
            &mut diagnostics,
            "invalid_magic",
            "input is not an ELF file",
            None,
            None,
        );
        let mut r = empty();
        r.diagnostics = diagnostics;
        return r;
    }
    if data.len() < 16 {
        diag(
            &mut diagnostics,
            "truncated_header",
            "ELF identification is truncated",
            None,
            Some(data.len() as u64),
        );
        let mut r = empty();
        r.diagnostics = diagnostics;
        return r;
    }
    let class = data[4];
    if data[6] != 1 {
        diag(
            &mut diagnostics,
            "invalid_ident_version",
            "unsupported ELF identification version",
            None,
            Some(6),
        );
        let mut r = empty();
        r.diagnostics = diagnostics;
        return r;
    }
    let endian = match data[5] {
        1 => Endian::Little,
        2 => Endian::Big,
        _ => {
            diag(
                &mut diagnostics,
                "invalid_encoding",
                "unsupported ELF byte order",
                None,
                Some(5),
            );
            let mut r = empty();
            r.diagnostics = diagnostics;
            return r;
        }
    };
    if !matches!(class, 1 | 2) {
        diag(
            &mut diagnostics,
            "invalid_class",
            "unsupported ELF class",
            None,
            Some(4),
        );
        let mut r = empty();
        r.diagnostics = diagnostics;
        return r;
    }
    let is64 = class == 2;
    let hdr = if is64 { 64 } else { 52 };
    if data.len() < hdr {
        diag(
            &mut diagnostics,
            "truncated_header",
            "ELF header is truncated",
            None,
            Some(data.len() as u64),
        );
        let mut r = empty();
        r.class = if is64 { "ELF64" } else { "ELF32" }.into();
        r.diagnostics = diagnostics;
        return r;
    }
    let u16at = |o: usize| endian.u16(&data[o..o + 2]);
    if endian.u32(&data[20..24]) != 1 {
        diag(
            &mut diagnostics,
            "invalid_header_version",
            "unsupported ELF header version",
            None,
            Some(20),
        );
        let mut r = empty();
        r.class = if is64 { "ELF64" } else { "ELF32" }.into();
        r.diagnostics = diagnostics;
        return r;
    }
    let machine = u16at(18);
    let (shoff, shentsize, mut shnum, mut shstrndx) = if is64 {
        (endian.u64(&data[40..48]), u16at(58), u16at(60), u16at(62))
    } else {
        (
            u64::from(endian.u32(&data[32..36])),
            u16at(46),
            u16at(48),
            u16at(50),
        )
    };
    let minsh = if is64 { 64 } else { 40 };
    if shnum == 0 && shoff != 0 {
        let Some(section_zero) = range(data, shoff, minsh as u64) else {
            diag(
                &mut diagnostics,
                "invalid_section_table",
                "section zero for extended numbering is out of range",
                None,
                Some(shoff),
            );
            let mut r = empty();
            r.class = if is64 { "ELF64" } else { "ELF32" }.into();
            r.diagnostics = diagnostics;
            return r;
        };
        let extended_count = if is64 {
            endian.u64(&section_zero[32..40])
        } else {
            u64::from(endian.u32(&section_zero[20..24]))
        };
        if extended_count > u64::from(u16::MAX) {
            diag(
                &mut diagnostics,
                "section_limit_exceeded",
                "extended section count cannot be represented",
                None,
                Some(shoff),
            );
            let mut r = empty();
            r.class = if is64 { "ELF64" } else { "ELF32" }.into();
            r.diagnostics = diagnostics;
            return r;
        }
        shnum = extended_count as u16;
        if shstrndx == 0xffff {
            let extended_index = if is64 {
                endian.u32(&section_zero[40..44])
            } else {
                endian.u32(&section_zero[24..28])
            };
            if extended_index > u32::from(u16::MAX) {
                diag(
                    &mut diagnostics,
                    "invalid_string_table_index",
                    "extended section-name string table index is too large",
                    None,
                    Some(shoff),
                );
                let mut r = empty();
                r.class = if is64 { "ELF64" } else { "ELF32" }.into();
                r.diagnostics = diagnostics;
                return r;
            }
            shstrndx = extended_index as u16;
        }
    }
    let table_bytes = u64::from(shentsize).checked_mul(u64::from(shnum));
    if shnum as usize > max_sections.min(MAX_SECTIONS)
        || (shentsize as usize) < minsh
        || (shnum > 0 && table_bytes.and_then(|n| range(data, shoff, n)).is_none())
    {
        diag(
            &mut diagnostics,
            "invalid_section_table",
            "section table is out of range or has invalid dimensions",
            None,
            Some(shoff),
        );
        let mut r = empty();
        r.class = if is64 { "ELF64" } else { "ELF32" }.into();
        r.endian = if matches!(endian, Endian::Little) {
            "little"
        } else {
            "big"
        }
        .into();
        r.machine = machine;
        r.diagnostics = diagnostics;
        return r;
    }
    let mut raw = Vec::new();
    for i in 0..shnum as usize {
        let o = shoff as usize + i * shentsize as usize;
        let b = &data[o..o + shentsize as usize];
        let (name, typ, off, size, link, info, ent) = if is64 {
            (
                endian.u32(&b[0..4]),
                endian.u32(&b[4..8]),
                endian.u64(&b[24..32]),
                endian.u64(&b[32..40]),
                endian.u32(&b[40..44]),
                endian.u32(&b[44..48]),
                endian.u64(&b[56..64]),
            )
        } else {
            (
                endian.u32(&b[0..4]),
                endian.u32(&b[4..8]),
                u64::from(endian.u32(&b[16..20])),
                u64::from(endian.u32(&b[20..24])),
                endian.u32(&b[24..28]),
                endian.u32(&b[28..32]),
                u64::from(endian.u32(&b[36..40])),
            )
        };
        raw.push(Sh {
            name,
            typ,
            off,
            size,
            link,
            info,
            entsize: ent,
        });
    }
    let strings = raw
        .get(shstrndx as usize)
        .filter(|s| s.typ == 3)
        .and_then(|s| range(data, s.off, s.size))
        .unwrap_or(&[]);
    if shnum > 0
        && (shstrndx as usize >= raw.len()
            || raw
                .get(shstrndx as usize)
                .is_none_or(|s| s.typ != 3 || range(data, s.off, s.size).is_none()))
    {
        diag(
            &mut diagnostics,
            "invalid_string_table_index",
            "section-name string table index is invalid",
            None,
            None,
        );
    }
    let mut sections = Vec::new();
    for (i, s) in raw.iter().enumerate() {
        if s.typ != 8 && range(data, s.off, s.size).is_none() {
            diag(
                &mut diagnostics,
                "section_out_of_range",
                "section data exceeds file bounds",
                Some(i),
                Some(s.off),
            );
        }
        sections.push(Section {
            index: i,
            name: cstr(strings, s.name as usize),
            section_type: s.typ,
            offset: s.off,
            size: s.size,
        });
    }
    let mut dynamic_dependencies = Vec::new();
    for (di, section) in raw.iter().enumerate().filter(|(_, s)| s.typ == 6) {
        let min = if is64 { 16usize } else { 8usize };
        let entry_size = usize::try_from(section.entsize).ok();
        if entry_size.is_none_or(|n| {
            n < min
                || n == 0
                || section.size % n as u64 != 0
                || section.size / n as u64 > max_records as u64
        }) {
            diag(
                &mut diagnostics,
                "invalid_dynamic_table",
                "dynamic entry size or count is invalid",
                Some(di),
                Some(section.off),
            );
            continue;
        }
        let Some(bytes) = range(data, section.off, section.size) else {
            diag(
                &mut diagnostics,
                "dynamic_table_out_of_range",
                "dynamic table exceeds file bounds",
                Some(di),
                Some(section.off),
            );
            continue;
        };
        let Some(strings_section) = raw.get(section.link as usize).filter(|s| s.typ == 3) else {
            diag(
                &mut diagnostics,
                "invalid_dynamic_string_table",
                "dynamic section links to an invalid string table",
                Some(di),
                None,
            );
            continue;
        };
        let Some(strings) = range(data, strings_section.off, strings_section.size) else {
            diag(
                &mut diagnostics,
                "dynamic_string_table_out_of_range",
                "dynamic strings exceed file bounds",
                Some(section.link as usize),
                Some(strings_section.off),
            );
            continue;
        };
        let n = entry_size.expect("validated entry size");
        for (index, entry) in bytes.chunks_exact(n).enumerate() {
            let tag = if is64 {
                endian.u64(&entry[..8]) as i64
            } else {
                i64::from(endian.u32(&entry[..4]) as i32)
            };
            if tag == 0 {
                break;
            }
            if tag == 1 {
                let value = if is64 {
                    endian.u64(&entry[8..16])
                } else {
                    u64::from(endian.u32(&entry[4..8]))
                };
                let name = usize::try_from(value)
                    .ok()
                    .filter(|offset| *offset < strings.len())
                    .map(|offset| cstr(strings, offset));
                if name.as_deref().is_none_or(str::is_empty) {
                    diag(
                        &mut diagnostics,
                        "invalid_dynamic_dependency",
                        "DT_NEEDED has an invalid or empty string",
                        Some(di),
                        Some(section.off + (index * n) as u64),
                    );
                } else {
                    dynamic_dependencies.push(name.expect("validated dependency string"));
                }
            }
        }
    }
    let mut symbols = Vec::new();
    let mut total_records = 0usize;
    let mut dynamic_entries = Vec::new();
    for (di, d) in raw.iter().enumerate().filter(|(_, s)| s.typ == 6) {
        let min = if is64 { 16 } else { 8 };
        if d.entsize < min
            || d.entsize == 0
            || d.size % d.entsize != 0
            || d.size / d.entsize > max_records as u64
        {
            diag(
                &mut diagnostics,
                "invalid_dynamic_table",
                "dynamic entry dimensions are invalid",
                Some(di),
                Some(d.off),
            );
            continue;
        }
        let Some(bytes) = range(data, d.off, d.size) else {
            diag(
                &mut diagnostics,
                "dynamic_table_out_of_range",
                "dynamic table exceeds file bounds",
                Some(di),
                Some(d.off),
            );
            continue;
        };
        let dynstr = raw
            .get(d.link as usize)
            .filter(|s| s.typ == 3)
            .and_then(|s| range(data, s.off, s.size));
        for (idx, b) in bytes.chunks_exact(d.entsize as usize).enumerate() {
            let (tag, value) = if is64 {
                (endian.u64(&b[..8]) as i64, endian.u64(&b[8..16]))
            } else {
                (
                    endian.u32(&b[..4]) as i32 as i64,
                    u64::from(endian.u32(&b[4..8])),
                )
            };
            if tag == 0 {
                break;
            }
            let string = if matches!(tag, 1 | 14 | 15 | 29) {
                dynstr.and_then(|s| {
                    usize::try_from(value)
                        .ok()
                        .filter(|offset| *offset < s.len())
                        .map(|offset| cstr(s, offset))
                })
            } else {
                None
            };
            dynamic_entries.push(DynamicEntry {
                section: di,
                file_offset: d.off + (idx as u64) * d.entsize,
                tag,
                value,
                string,
            });
        }
    }
    let mut sym_lookup: HashMap<(usize, usize), (String, u8, u16)> = HashMap::new();
    let mut definitions: HashMap<String, (usize, usize)> = HashMap::new();
    for (ti, t) in raw
        .iter()
        .enumerate()
        .filter(|(_, s)| s.typ == 2 || s.typ == 11)
    {
        let min = if is64 { 24 } else { 16 };
        if usize::try_from(t.entsize).ok().is_none_or(|n| n < min)
            || t.entsize == 0
            || t.size % t.entsize != 0
            || t.size / t.entsize > max_records.saturating_sub(total_records) as u64
        {
            diag(
                &mut diagnostics,
                "invalid_symbol_table",
                "symbol table entry size or count is invalid",
                Some(ti),
                Some(t.off),
            );
            continue;
        }
        let Some(bytes) = range(data, t.off, t.size) else {
            diag(
                &mut diagnostics,
                "symbol_table_out_of_range",
                "symbol table exceeds file bounds",
                Some(ti),
                Some(t.off),
            );
            continue;
        };
        total_records = total_records.saturating_add((t.size / t.entsize) as usize);
        let Some(strsec) = raw.get(t.link as usize) else {
            diag(
                &mut diagnostics,
                "invalid_symbol_string_index",
                "symbol table links to an invalid string table",
                Some(ti),
                None,
            );
            continue;
        };
        if strsec.typ != 3 {
            diag(
                &mut diagnostics,
                "invalid_symbol_string_index",
                "symbol table link does not name a string table",
                Some(ti),
                None,
            );
            continue;
        }
        let Some(names) = range(data, strsec.off, strsec.size) else {
            diag(
                &mut diagnostics,
                "symbol_string_table_out_of_range",
                "symbol names exceed file bounds",
                Some(t.link as usize),
                Some(strsec.off),
            );
            continue;
        };
        for (si, b) in bytes
            .chunks_exact(usize::try_from(t.entsize).expect("validated entry size"))
            .enumerate()
        {
            let (no, info, shndx, value, size) = if is64 {
                (
                    endian.u32(&b[0..4]),
                    b[4],
                    endian.u16(&b[6..8]),
                    endian.u64(&b[8..16]),
                    endian.u64(&b[16..24]),
                )
            } else {
                (
                    endian.u32(&b[0..4]),
                    b[12],
                    endian.u16(&b[14..16]),
                    u64::from(endian.u32(&b[4..8])),
                    u64::from(endian.u32(&b[8..12])),
                )
            };
            let name = cstr(names, no as usize);
            if no != 0 && (no as usize >= names.len() || !names[no as usize..].contains(&0)) {
                diag(
                    &mut diagnostics,
                    "invalid_symbol_name",
                    "symbol name offset is outside or unterminated in its string table",
                    Some(ti),
                    Some(strsec.off + u64::from(no)),
                );
            }
            sym_lookup.insert((ti, si), (name.clone(), info >> 4, shndx));
            if shndx != 0 && shndx < 0xff00 && usize::from(shndx) >= raw.len() {
                diag(
                    &mut diagnostics,
                    "invalid_symbol_section_index",
                    "symbol references an invalid section index",
                    Some(ti),
                    None,
                );
            }
            if !name.is_empty() && shndx != 0 && shndx < 0xff00 && info >> 4 != 0 {
                if let Some((ot, oi)) = definitions.insert(name.clone(), (ti, si)) {
                    diag(
                        &mut diagnostics,
                        "duplicate_definition",
                        format!("symbol {name:?} is defined in tables {ot}:{oi} and {ti}:{si}"),
                        Some(ti),
                        None,
                    );
                }
            }
            symbols.push(Symbol {
                table_section: ti,
                index: si,
                name,
                value,
                size,
                binding: info >> 4,
                symbol_type: info & 15,
                section_index: shndx,
            });
        }
    }
    let mut relocations = Vec::new();
    let mut dynamic_relocation_sections = std::collections::HashSet::new();
    for (ri, rel) in raw
        .iter()
        .enumerate()
        .filter(|(_, s)| s.typ == 4 || s.typ == 9)
    {
        if rel.info as usize == 0
            || raw
                .get(rel.info as usize)
                .is_some_and(|target| target.typ == 6)
        {
            dynamic_relocation_sections.insert(ri);
        }
        let min = if is64 {
            if rel.typ == 4 {
                24
            } else {
                16
            }
        } else if rel.typ == 4 {
            12
        } else {
            8
        };
        if usize::try_from(rel.entsize).ok().is_none_or(|n| n < min)
            || rel.entsize == 0
            || rel.size % rel.entsize != 0
            || rel.size / rel.entsize > max_records.saturating_sub(total_records) as u64
        {
            diag(
                &mut diagnostics,
                "invalid_relocation_table",
                "relocation entry size or count is invalid",
                Some(ri),
                Some(rel.off),
            );
            continue;
        }
        let Some(bytes) = range(data, rel.off, rel.size) else {
            diag(
                &mut diagnostics,
                "relocation_table_out_of_range",
                "relocation table exceeds file bounds",
                Some(ri),
                Some(rel.off),
            );
            continue;
        };
        total_records = total_records.saturating_add((rel.size / rel.entsize) as usize);
        let symtab = rel.link as usize;
        if raw.get(symtab).is_none_or(|s| s.typ != 2 && s.typ != 11) {
            diag(
                &mut diagnostics,
                "invalid_relocation_symbol_table",
                "relocation section links to an invalid symbol table",
                Some(ri),
                None,
            );
            continue;
        }
        if rel.link as usize >= raw.len() {
            diag(
                &mut diagnostics,
                "invalid_relocation_symbol_table",
                "relocation section links to an invalid symbol table",
                Some(ri),
                None,
            );
            continue;
        }
        if rel.info as usize >= raw.len() {
            diag(
                &mut diagnostics,
                "invalid_relocation_target_section",
                "relocation section targets an invalid section",
                Some(ri),
                None,
            );
        }
        for (record_index, b) in bytes
            .chunks_exact(usize::try_from(rel.entsize).expect("validated entry size"))
            .enumerate()
        {
            let (off, info) = if is64 {
                (endian.u64(&b[0..8]), endian.u64(&b[8..16]))
            } else {
                (
                    u64::from(endian.u32(&b[0..4])),
                    u64::from(endian.u32(&b[4..8])),
                )
            };
            let (si, ty) = if is64 {
                ((info >> 32) as usize, info as u32)
            } else {
                ((info >> 8) as usize, (info & 255) as u32)
            };
            let symbol_record = sym_lookup.get(&(symtab, si));
            let name = symbol_record.map(|s| s.0.clone());
            let defined = symbol_record.is_some_and(|s| s.2 != 0);
            let weak = symbol_record.is_some_and(|s| s.1 == 2);
            if !defined {
                diag(
                    &mut diagnostics,
                    "unresolved_symbol",
                    "relocation references a missing symbol",
                    Some(ri),
                    Some(off),
                );
            } else if name.as_deref() == Some("") {
                diag(
                    &mut diagnostics,
                    "unresolved_symbol",
                    "relocation references an unnamed symbol",
                    Some(ri),
                    Some(off),
                );
            }
            let (arch, kind) = reloc_kind(machine, ty);
            if kind == "unknown" {
                diag(
                    &mut diagnostics,
                    "unsupported_relocation",
                    "relocation type is not in the supported initial set",
                    Some(ri),
                    Some(off),
                );
            }
            let status = if kind == "unknown" {
                "unsupported"
            } else if defined {
                "resolved"
            } else {
                "unresolved"
            };
            let severity = if status == "unsupported" || status == "unresolved" {
                "error"
            } else if weak {
                "warning"
            } else {
                "info"
            };
            relocations.push(Relocation {
                section: ri,
                record_file_offset: rel.off + (record_index as u64) * rel.entsize,
                offset: off,
                relocation_type: ty,
                symbol_index: si,
                symbol: name.clone(),
                resolved: defined && name.as_ref().is_some_and(|x| !x.is_empty()),
                architecture: arch.into(),
                kind: kind.into(),
                status: status.into(),
                severity: severity.into(),
            });
        }
    }
    let mut spans: Vec<(u64, u64, usize)> = raw
        .iter()
        .enumerate()
        .filter(|(_, s)| s.typ != 8 && s.size > 0)
        .filter_map(|(i, s)| s.off.checked_add(s.size).map(|end| (s.off, end, i)))
        .collect();
    spans.sort_unstable();
    for w in spans.windows(2) {
        if w[1].0 < w[0].1 {
            diag(
                &mut diagnostics,
                "overlapping_sections",
                format!("sections {} and {} overlap", w[0].2, w[1].2),
                Some(w[1].2),
                Some(w[1].0),
            );
        }
    }
    let mut summary = Summary {
        relocation_count: relocations.len(),
        ..Summary::default()
    };
    for relocation in &relocations {
        *summary.by_type.entry(relocation.kind.clone()).or_default() += 1;
        *summary
            .by_severity
            .entry(relocation.severity.clone())
            .or_default() += 1;
        match relocation.status.as_str() {
            "resolved" => summary.resolved += 1,
            "unresolved" => summary.unresolved += 1,
            _ => summary.unsupported += 1,
        }
        if relocation.severity == "warning" {
            summary.weak_bindings += 1;
        }
        if dynamic_relocation_sections.contains(&relocation.section) {
            summary.dynamic_relocation_count += 1;
            *summary
                .dynamic_relocation_by_type
                .entry(relocation.kind.clone())
                .or_default() += 1;
        }
    }
    Report {
        class: if is64 { "ELF64" } else { "ELF32" }.into(),
        endian: if matches!(endian, Endian::Little) {
            "little"
        } else {
            "big"
        }
        .into(),
        machine,
        sections,
        symbols,
        relocations,
        dynamic_dependencies,
        dynamic_entries,
        diagnostics,
        summary,
    }
}
fn reloc_kind(machine: u16, ty: u32) -> (&'static str, &'static str) {
    match (machine, ty) {
        (3, 1) => ("x86", "R_386_32"),
        (3, 2) => ("x86", "R_386_PC32"),
        (3, 6) => ("x86", "R_386_GLOB_DAT"),
        (3, 7) => ("x86", "R_386_JUMP_SLOT"),
        (62, 1) => ("x86_64", "R_X86_64_64"),
        (62, 2) => ("x86_64", "R_X86_64_PC32"),
        (62, 4) => ("x86_64", "R_X86_64_PLT32"),
        (62, 6) => ("x86_64", "R_X86_64_GLOB_DAT"),
        (62, 7) => ("x86_64", "R_X86_64_JUMP_SLOT"),
        (62, 8) => ("x86_64", "R_X86_64_RELATIVE"),
        (183, 257) => ("aarch64", "R_AARCH64_ABS64"),
        (183, 258) => ("aarch64", "R_AARCH64_ABS32"),
        (183, 260) => ("aarch64", "R_AARCH64_PREL64"),
        (183, 1025) => ("aarch64", "R_AARCH64_GLOB_DAT"),
        (183, 1026) => ("aarch64", "R_AARCH64_JUMP_SLOT"),
        _ => ("unknown", "unknown"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put16(b: &mut [u8], p: usize, n: u16, be: bool) {
        b[p..p + 2].copy_from_slice(&if be { n.to_be_bytes() } else { n.to_le_bytes() });
    }
    fn put32(b: &mut [u8], p: usize, n: u32, be: bool) {
        b[p..p + 4].copy_from_slice(&if be { n.to_be_bytes() } else { n.to_le_bytes() });
    }
    fn put64(b: &mut [u8], p: usize, n: u64, be: bool) {
        b[p..p + 8].copy_from_slice(&if be { n.to_be_bytes() } else { n.to_le_bytes() });
    }

    // Relocatable ELF with a section-name table, a named symbol, and one REL[A] record.
    fn object(is64: bool, be: bool, machine: u16, ty: u32) -> Vec<u8> {
        let (hdr, sh, sy, re) = if is64 {
            (64, 64, 24, 24)
        } else {
            (52, 40, 16, 8)
        };
        let names = b"\0.shstrtab\0.strtab\0.symtab\0.reloc\0";
        let strings = b"\0target\0";
        let no = hdr;
        let so = no + names.len();
        let yo = so + strings.len();
        let ro = yo + 2 * sy;
        let sho = ro + re;
        let mut b = vec![0; sho + 5 * sh];
        b[..16].copy_from_slice(b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
        b[4] = if is64 { 2 } else { 1 };
        b[5] = if be { 2 } else { 1 };
        put16(&mut b, 16, 1, be);
        put16(&mut b, 18, machine, be);
        put32(&mut b, 20, 1, be);
        if is64 {
            put64(&mut b, 40, sho as u64, be);
            put16(&mut b, 52, 64, be);
            put16(&mut b, 58, sh as u16, be);
            put16(&mut b, 60, 5, be);
            put16(&mut b, 62, 1, be);
        } else {
            put32(&mut b, 32, sho as u32, be);
            put16(&mut b, 40, 52, be);
            put16(&mut b, 46, sh as u16, be);
            put16(&mut b, 48, 5, be);
            put16(&mut b, 50, 1, be);
        }
        b[no..no + names.len()].copy_from_slice(names);
        b[so..so + strings.len()].copy_from_slice(strings);
        let sym = yo + sy;
        if is64 {
            put32(&mut b, sym, 1, be);
            b[sym + 4] = 0x12;
            put16(&mut b, sym + 6, 1, be);
            put64(&mut b, sym + 8, 0x1234, be);
            put64(&mut b, sym + 16, 8, be);
            put64(&mut b, ro, 0x20, be);
            put64(&mut b, ro + 8, (1u64 << 32) | u64::from(ty), be);
        } else {
            put32(&mut b, sym, 1, be);
            put32(&mut b, sym + 4, 0x1234, be);
            put32(&mut b, sym + 8, 8, be);
            b[sym + 12] = 0x12;
            put16(&mut b, sym + 14, 1, be);
            put32(&mut b, ro, 0x20, be);
            put32(&mut b, ro + 4, (1 << 8) | ty, be);
        }
        let sections = [
            (1, 3, no, names.len(), 0, 0, 0),
            (11, 3, so, strings.len(), 0, 0, 0),
            (19, 2, yo, 2 * sy, 2, 1, sy),
            (27, if is64 { 4 } else { 9 }, ro, re, 3, 1, re),
        ];
        for (i, (name, typ, off, size, link, info, ent)) in sections.into_iter().enumerate() {
            let p = sho + (i + 1) * sh;
            put32(&mut b, p, name, be);
            put32(&mut b, p + 4, typ, be);
            if is64 {
                put64(&mut b, p + 24, off as u64, be);
                put64(&mut b, p + 32, size as u64, be);
                put32(&mut b, p + 40, link, be);
                put32(&mut b, p + 44, info, be);
                put64(&mut b, p + 56, ent as u64, be);
            } else {
                put32(&mut b, p + 16, off as u32, be);
                put32(&mut b, p + 20, size as u32, be);
                put32(&mut b, p + 24, link, be);
                put32(&mut b, p + 28, info, be);
                put32(&mut b, p + 36, ent as u32, be);
            }
        }
        b
    }

    #[test]
    fn elf32_elf64_symbols_and_supported_relocations_decode() {
        for (is64, be, machine, ty, kind) in [
            (false, false, 3, 2, "R_386_PC32"),
            (false, true, 3, 1, "R_386_32"),
            (true, false, 62, 4, "R_X86_64_PLT32"),
            (true, true, 62, 1, "R_X86_64_64"),
            (true, false, 183, 257, "R_AARCH64_ABS64"),
            (true, true, 183, 260, "R_AARCH64_PREL64"),
        ] {
            let r = inspect(&object(is64, be, machine, ty));
            assert!(r.diagnostics.is_empty());
            assert_eq!(r.class, if is64 { "ELF64" } else { "ELF32" });
            assert_eq!(r.endian, if be { "big" } else { "little" });
            assert_eq!(r.symbols[1].name, "target");
            assert_eq!(r.symbols[1].value, 0x1234);
            assert_eq!(r.relocations.len(), 1);
            assert_eq!(r.relocations[0].symbol.as_deref(), Some("target"));
            assert!(r.relocations[0].resolved);
            assert_eq!(r.relocations[0].kind, kind);
            assert_eq!(r.relocations[0].offset, 0x20);
        }
    }

    #[test]
    fn unsupported_relocation_and_missing_symbol_are_diagnostics() {
        let mut b = object(true, false, 62, 999);
        let sho = u64::from_le_bytes(b[40..48].try_into().unwrap()) as usize;
        let ro = u64::from_le_bytes(b[sho + 4 * 64 + 24..sho + 4 * 64 + 32].try_into().unwrap())
            as usize;
        put64(&mut b, ro + 8, (9u64 << 32) | 999, false);
        let r = inspect(&b);
        assert_eq!(r.relocations[0].symbol_index, 9);
        assert!(!r.relocations[0].resolved);
        assert_eq!(
            r.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(),
            ["unresolved_symbol", "unsupported_relocation"]
        );
        assert_eq!(r.diagnostics[0].section, Some(4));
        assert_eq!(r.diagnostics[0].offset, Some(0x20));
    }

    #[test]
    fn unresolved_weak_and_bounded_record_count_are_classified() {
        let mut b = object(true, false, 62, 2);
        let sho = u64::from_le_bytes(b[40..48].try_into().unwrap()) as usize;
        let sym = u64::from_le_bytes(b[sho + 3 * 64 + 24..sho + 3 * 64 + 32].try_into().unwrap())
            as usize;
        // A weak undefined dynamic reference remains unresolved and is an error.
        b[sym + 24 + 4] = 0x22;
        put16(&mut b, sym + 24 + 6, 0, false);
        let r = inspect(&b);
        assert_eq!(r.relocations[0].status, "unresolved");
        assert_eq!(r.relocations[0].severity, "error");
        assert_eq!(r.summary.unresolved, 1);
        assert_eq!(r.summary.by_type.get("R_X86_64_PC32"), Some(&1));
        let r = inspect_with_limits(&b, 0);
        assert!(r
            .diagnostics
            .iter()
            .any(|d| d.code == "invalid_symbol_table"));
    }

    #[test]
    fn malformed_tables_and_truncated_headers_have_structured_codes() {
        let mut b = object(true, false, 62, 1);
        put64(&mut b, 40, u64::MAX, false);
        assert_eq!(inspect(&b).diagnostics[0].code, "invalid_section_table");
        let mut b = object(true, false, 62, 1);
        let sho = u64::from_le_bytes(b[40..48].try_into().unwrap()) as usize;
        put64(&mut b, sho + 4 * 64 + 56, 0, false);
        let r = inspect(&b);
        assert_eq!(r.diagnostics[0].code, "invalid_relocation_table");
        assert_eq!(r.diagnostics[0].section, Some(4));
        let r = inspect(b"\x7fELF\x02\x01");
        assert_eq!(r.diagnostics[0].code, "truncated_header");
        assert_eq!(r.diagnostics[0].offset, Some(6));
        assert_eq!(inspect(b"hello").diagnostics[0].code, "invalid_magic");
    }

    #[test]
    fn committed_fixtures_report_expected_findings_and_bounds() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let valid = inspect(&std::fs::read(root.join("valid-empty.elf")).unwrap());
        assert!(valid.diagnostics.is_empty());
        assert!(valid.sections.is_empty());
        let unresolved = inspect(&std::fs::read(root.join("unresolved-symbol.elf")).unwrap());
        assert_eq!(unresolved.relocations[0].symbol.as_deref(), Some("missing"));
        assert_eq!(unresolved.relocations[0].status, "unresolved");
        assert_eq!(unresolved.summary.unresolved, 1);
        for fixture in ["bad-section-table.elf", "truncated.elf"] {
            assert!(!inspect(&std::fs::read(root.join(fixture)).unwrap())
                .diagnostics
                .is_empty());
        }
    }

    #[test]
    fn json_summary_order_is_deterministic() {
        let report = inspect(&object(true, false, 62, 4));
        let first = serde_json::to_string(&report).unwrap();
        let second = serde_json::to_string(&report).unwrap();
        assert_eq!(first, second);
        assert!(first.find("R_X86_64_PLT32").is_some());
    }

    #[test]
    fn section_name_and_symbol_name_offsets_are_validated() {
        let mut b = object(true, false, 62, 1);
        // Point the section-name table at a non-string section.
        let shoff = u64::from_le_bytes(b[40..48].try_into().unwrap()) as usize;
        put32(&mut b, shoff + 2 * 64 + 4, 1, false);
        put16(&mut b, 62, 2, false);
        let report = inspect(&b);
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.code == "invalid_string_table_index"));

        let mut b = object(true, false, 62, 1);
        let sho = u64::from_le_bytes(b[40..48].try_into().unwrap()) as usize;
        let sym = u64::from_le_bytes(b[sho + 3 * 64 + 24..sho + 3 * 64 + 32].try_into().unwrap())
            as usize;
        put32(&mut b, sym + 24, u32::MAX, false);
        let report = inspect(&b);
        let name_error = report
            .diagnostics
            .iter()
            .find(|d| d.code == "invalid_symbol_name")
            .unwrap();
        assert!(name_error.offset.unwrap() > b.len() as u64);
    }
}
