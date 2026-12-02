use serde::Serialize;
use std::collections::HashMap;

const MAX_SECTIONS: usize = 65_536;
const MAX_RECORDS: usize = 2_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Endian {
    Little,
    Big,
}
impl Endian {
    fn u16(self, b: &[u8]) -> u16 {
        let a = [b[0], b[1]];
        match self {
            Self::Little => u16::from_le_bytes(a),
            Self::Big => u16::from_be_bytes(a),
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
    let a = usize::try_from(off).ok()?;
    let n = usize::try_from(len).ok()?;
    data.get(a..a.checked_add(n)?)
}
fn cstr(data: &[u8], off: u32) -> String {
    data.get(off as usize..)
        .map(|s| {
            String::from_utf8_lossy(&s[..s.iter().position(|b| *b == 0).unwrap_or(s.len())])
                .into_owned()
        })
        .unwrap_or_default()
}
#[derive(Debug, Serialize, Clone)]
pub struct Diagnostic {
    pub code: &'static str,
    pub severity: &'static str,
    pub message: String,
    pub section: Option<usize>,
    pub offset: Option<u64>,
}
#[derive(Debug, Serialize)]
pub struct Section {
    pub index: usize,
    pub name: String,
    pub section_type: u32,
    pub offset: u64,
    pub size: u64,
}
#[derive(Debug, Serialize)]
pub struct Symbol {
    pub table_section: usize,
    pub index: usize,
    pub name: String,
    pub value: u64,
    pub size: u64,
    pub binding: u8,
    pub symbol_type: u8,
    pub section_index: u32,
}
#[derive(Debug, Serialize)]
pub struct Relocation {
    pub section: usize,
    pub target_section: u32,
    pub offset: u64,
    pub relocation_type: u32,
    pub symbol_index: usize,
    pub symbol: Option<String>,
    pub binding: Option<u8>,
    pub resolved: bool,
    pub architecture: String,
    pub kind: String,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub class: String,
    pub endian: String,
    pub machine: u16,
    pub sections: Vec<Section>,
    pub symbols: Vec<Symbol>,
    pub relocations: Vec<Relocation>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Debug, Serialize)]
pub struct ParseError {
    pub code: &'static str,
    pub offset: Option<u64>,
    pub message: String,
}
impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for ParseError {}
fn fail(code: &'static str, offset: Option<u64>, message: &str) -> ParseError {
    ParseError {
        code,
        offset,
        message: message.into(),
    }
}
fn diag(
    out: &mut Vec<Diagnostic>,
    code: &'static str,
    severity: &'static str,
    message: impl Into<String>,
    section: Option<usize>,
    offset: Option<u64>,
) {
    out.push(Diagnostic {
        code,
        severity,
        message: message.into(),
        section,
        offset,
    });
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

pub fn inspect(data: &[u8]) -> Result<Report, ParseError> {
    inspect_with_limits(data, MAX_RECORDS)
}
pub fn inspect_with_limits(data: &[u8], max_records: usize) -> Result<Report, ParseError> {
    if data.len() < 4 {
        return Err(fail(
            "truncated_header",
            Some(data.len() as u64),
            "ELF identification is truncated",
        ));
    }
    if &data[..4] != b"\x7fELF" {
        return Err(fail("invalid_magic", None, "input is not an ELF file"));
    }
    if data.len() < 16 {
        return Err(fail(
            "truncated_header",
            Some(data.len() as u64),
            "ELF identification is truncated",
        ));
    }
    let class = data[4];
    if !matches!(class, 1 | 2) {
        return Err(fail("invalid_class", Some(4), "unsupported ELF class"));
    }
    let endian = match data[5] {
        1 => Endian::Little,
        2 => Endian::Big,
        _ => {
            return Err(fail(
                "invalid_encoding",
                Some(5),
                "unsupported ELF byte order",
            ))
        }
    };
    if data[6] != 1 {
        return Err(fail(
            "invalid_ident_version",
            Some(6),
            "unsupported ELF identification version",
        ));
    }
    let is64 = class == 2;
    let hdr = if is64 { 64 } else { 52 };
    if data.len() < hdr {
        return Err(fail(
            "truncated_header",
            Some(data.len() as u64),
            "ELF header is truncated",
        ));
    }
    let u16at = |o: usize| endian.u16(&data[o..o + 2]);
    let u32at = |o: usize| endian.u32(&data[o..o + 4]);
    let machine = u16at(18);
    let version = u32at(20);
    if version != 1 {
        return Err(fail("invalid_version", Some(20), "unsupported ELF version"));
    }
    let (shoff, ehsize, shentsize, mut shnum, mut shstrndx) = if is64 {
        (
            endian.u64(&data[40..48]),
            u16at(52),
            u64::from(u16at(58)),
            u64::from(u16at(60)),
            u64::from(u16at(62)),
        )
    } else {
        (
            u64::from(u32at(32)),
            u16at(40),
            u64::from(u16at(46)),
            u64::from(u16at(48)),
            u64::from(u16at(50)),
        )
    };
    if (ehsize as usize) < hdr {
        return Err(fail(
            "invalid_header_size",
            Some(if is64 { 52 } else { 40 }),
            "ELF header size is too small",
        ));
    }
    let shmin = if is64 { 64 } else { 40 };
    if shoff == 0 {
        if shnum != 0 || shstrndx != 0 {
            return Err(fail(
                "invalid_section_table",
                Some(shoff),
                "section metadata is present without a section table",
            ));
        }
        return Ok(Report {
            class: if is64 { "ELF64" } else { "ELF32" }.into(),
            endian: if endian == Endian::Little {
                "little"
            } else {
                "big"
            }
            .into(),
            machine,
            sections: vec![],
            symbols: vec![],
            relocations: vec![],
            diagnostics: vec![],
        });
    }
    if shentsize < shmin {
        return Err(fail(
            "invalid_section_table",
            Some(shoff),
            "section entry size is smaller than the ELF minimum",
        ));
    }
    let first = range(data, shoff, shentsize).ok_or_else(|| {
        fail(
            "invalid_section_table",
            Some(shoff.min(data.len() as u64)),
            "section zero is outside file bounds",
        )
    })?;
    if shnum == 0 {
        shnum = if is64 {
            endian.u64(&first[32..40])
        } else {
            u64::from(endian.u32(&first[20..24]))
        };
    }
    if shstrndx == 0xffff {
        shstrndx = if is64 {
            u64::from(endian.u32(&first[40..44]))
        } else {
            u64::from(endian.u32(&first[24..28]))
        };
    }
    if shnum > MAX_SECTIONS as u64 {
        return Err(fail(
            "section_limit_exceeded",
            Some(shoff),
            "section count exceeds configured maximum",
        ));
    }
    let table_size = shentsize.checked_mul(shnum).ok_or_else(|| {
        fail(
            "invalid_section_table",
            Some(shoff),
            "section table size overflows",
        )
    })?;
    range(data, shoff, table_size).ok_or_else(|| {
        fail(
            "invalid_section_table",
            Some(shoff),
            "section table exceeds file bounds",
        )
    })?;
    let mut raw = Vec::with_capacity(shnum as usize);
    for i in 0..shnum as usize {
        let off = shoff
            .checked_add((i as u64).checked_mul(shentsize).ok_or_else(|| {
                fail(
                    "invalid_section_table",
                    Some(shoff),
                    "section offset overflows",
                )
            })?)
            .ok_or_else(|| {
                fail(
                    "invalid_section_table",
                    Some(shoff),
                    "section offset overflows",
                )
            })?;
        let b = range(data, off, shentsize).unwrap();
        let s = if is64 {
            Sh {
                name: endian.u32(&b[0..4]),
                typ: endian.u32(&b[4..8]),
                off: endian.u64(&b[24..32]),
                size: endian.u64(&b[32..40]),
                link: endian.u32(&b[40..44]),
                info: endian.u32(&b[44..48]),
                entsize: endian.u64(&b[56..64]),
            }
        } else {
            Sh {
                name: endian.u32(&b[0..4]),
                typ: endian.u32(&b[4..8]),
                off: u64::from(endian.u32(&b[16..20])),
                size: u64::from(endian.u32(&b[20..24])),
                link: endian.u32(&b[24..28]),
                info: endian.u32(&b[28..32]),
                entsize: u64::from(endian.u32(&b[36..40])),
            }
        };
        raw.push(s);
    }
    let mut diagnostics = Vec::new();
    if shstrndx as usize >= raw.len() && shstrndx != 0 {
        diag(
            &mut diagnostics,
            "invalid_string_table_index",
            "error",
            "section-name string table index is invalid",
            None,
            None,
        );
    }
    let strings = raw
        .get(shstrndx as usize)
        .filter(|s| s.typ == 3)
        .and_then(|s| range(data, s.off, s.size))
        .unwrap_or(&[]);
    let mut sections = Vec::with_capacity(raw.len());
    for (i, s) in raw.iter().enumerate() {
        if s.typ != 8 && s.size > 0 && range(data, s.off, s.size).is_none() {
            diag(
                &mut diagnostics,
                "section_out_of_range",
                "error",
                "section data exceeds file bounds",
                Some(i),
                Some(s.off),
            );
        } else if s.typ != 8 && s.size > 0 && s.off < hdr as u64 {
            diag(
                &mut diagnostics,
                "section_overlaps_header",
                "warning",
                "section data overlaps the ELF header",
                Some(i),
                Some(s.off),
            );
        }
        if s.name as usize >= strings.len() && s.name != 0 {
            diag(
                &mut diagnostics,
                "invalid_section_name_offset",
                "warning",
                "section name offset is outside its string table",
                Some(i),
                None,
            );
        }
        sections.push(Section {
            index: i,
            name: cstr(strings, s.name),
            section_type: s.typ,
            offset: s.off,
            size: s.size,
        });
    }
    let mut symbols = Vec::new();
    let mut sym_lookup: HashMap<(usize, usize), (String, u8, u32)> = HashMap::new();
    let mut total = 0usize;
    for (ti, t) in raw
        .iter()
        .enumerate()
        .filter(|(_, s)| s.typ == 2 || s.typ == 11)
    {
        let min = if is64 { 24 } else { 16 };
        let count = t.size.checked_div(t.entsize).unwrap_or(0);
        if t.entsize < min
            || t.size % t.entsize.max(1) != 0
            || count > max_records as u64
            || usize::try_from(count)
                .ok()
                .and_then(|count| total.checked_add(count))
                .is_none_or(|n| n > max_records)
        {
            diag(
                &mut diagnostics,
                "invalid_symbol_table",
                "error",
                "symbol table entry size or aggregate count is invalid",
                Some(ti),
                Some(t.off),
            );
            continue;
        }
        let Some(bytes) = range(data, t.off, t.size) else {
            diag(
                &mut diagnostics,
                "symbol_table_out_of_range",
                "error",
                "symbol table exceeds file bounds",
                Some(ti),
                Some(t.off),
            );
            continue;
        };
        let Some(strsec) = raw.get(t.link as usize).filter(|s| s.typ == 3) else {
            diag(
                &mut diagnostics,
                "invalid_symbol_string_index",
                "error",
                "symbol table does not link to a valid string table",
                Some(ti),
                None,
            );
            continue;
        };
        let Some(names) = range(data, strsec.off, strsec.size) else {
            diag(
                &mut diagnostics,
                "symbol_string_table_out_of_range",
                "error",
                "symbol string table exceeds file bounds",
                Some(t.link as usize),
                Some(strsec.off),
            );
            continue;
        };
        total += usize::try_from(count).unwrap();
        for (si, b) in bytes.chunks_exact(t.entsize as usize).enumerate() {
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
            let name = cstr(names, no);
            let section_index = u32::from(shndx);
            sym_lookup.insert((ti, si), (name.clone(), info >> 4, section_index));
            if shndx != 0 && shndx < 0xff00 && usize::from(shndx) >= raw.len() {
                diag(
                    &mut diagnostics,
                    "invalid_symbol_section_index",
                    "error",
                    "symbol references an invalid section index",
                    Some(ti),
                    None,
                );
            }
            if shndx == 0 && info >> 4 == 1 && !name.is_empty() {
                diag(
                    &mut diagnostics,
                    "unresolved_symbol_definition",
                    "warning",
                    format!("global symbol {name:?} is undefined"),
                    Some(ti),
                    None,
                );
            }
            if no as usize >= names.len() && no != 0 {
                diag(
                    &mut diagnostics,
                    "invalid_symbol_name_offset",
                    "warning",
                    "symbol name offset is outside its string table",
                    Some(ti),
                    None,
                );
            }
            symbols.push(Symbol {
                table_section: ti,
                index: si,
                name,
                value,
                size,
                binding: info >> 4,
                symbol_type: info & 15,
                section_index,
            });
        }
    }
    let mut relocations = Vec::new();
    for (ri, rel) in raw
        .iter()
        .enumerate()
        .filter(|(_, s)| s.typ == 4 || s.typ == 9)
    {
        let min = match (is64, rel.typ) {
            (true, 4) => 24,
            (true, 9) => 16,
            (false, 4) => 12,
            _ => 8,
        };
        let count = rel.size.checked_div(rel.entsize).unwrap_or(0);
        if rel.entsize < min
            || rel.size % rel.entsize.max(1) != 0
            || count > max_records as u64
            || usize::try_from(count)
                .ok()
                .and_then(|count| total.checked_add(count))
                .is_none_or(|n| n > max_records)
        {
            diag(
                &mut diagnostics,
                "invalid_relocation_table",
                "error",
                "relocation entry size or aggregate count is invalid",
                Some(ri),
                Some(rel.off),
            );
            continue;
        }
        let Some(bytes) = range(data, rel.off, rel.size) else {
            diag(
                &mut diagnostics,
                "relocation_table_out_of_range",
                "error",
                "relocation table exceeds file bounds",
                Some(ri),
                Some(rel.off),
            );
            continue;
        };
        let symtab = rel.link as usize;
        if raw.get(symtab).is_none_or(|s| s.typ != 2 && s.typ != 11) {
            diag(
                &mut diagnostics,
                "invalid_relocation_symbol_table",
                "error",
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
                "error",
                "relocation section targets an invalid section",
                Some(ri),
                None,
            );
        } else if rel.info == 0 {
            diag(
                &mut diagnostics,
                "invalid_relocation_target_section",
                "warning",
                "relocation section has no target section",
                Some(ri),
                None,
            );
        }
        total += usize::try_from(count).unwrap();
        for b in bytes.chunks_exact(rel.entsize as usize) {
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
            let found = sym_lookup.get(&(symtab, si));
            let name = found.map(|x| x.0.clone());
            if found.is_none() || name.as_deref() == Some("") {
                diag(
                    &mut diagnostics,
                    "unresolved_symbol",
                    "warning",
                    "relocation references a missing or unnamed symbol",
                    Some(ri),
                    Some(off),
                );
            }
            if let Some((_, _, shndx)) = found {
                if *shndx == 0 {
                    diag(
                        &mut diagnostics,
                        "undefined_symbol_reference",
                        "warning",
                        "relocation references an undefined symbol",
                        Some(ri),
                        Some(off),
                    );
                }
            }
            if (rel.info as usize) < raw.len() && off >= raw[rel.info as usize].size {
                diag(
                    &mut diagnostics,
                    "relocation_offset_out_of_range",
                    "warning",
                    "relocation offset is outside its target section",
                    Some(ri),
                    Some(off),
                );
            }
            let (arch, kind) = reloc_kind(machine, ty);
            if kind == "unknown" {
                diag(
                    &mut diagnostics,
                    "unsupported_relocation",
                    "warning",
                    "relocation type is not supported",
                    Some(ri),
                    Some(off),
                );
            }
            relocations.push(Relocation {
                section: ri,
                target_section: rel.info,
                offset: off,
                relocation_type: ty,
                symbol_index: si,
                symbol: name.clone(),
                binding: found.map(|x| x.1),
                resolved: name.as_ref().is_some_and(|n| !n.is_empty())
                    && found.is_some_and(|x| x.2 != 0),
                architecture: arch.into(),
                kind: kind.into(),
            });
        }
    }
    let mut spans: Vec<_> = raw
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
                "warning",
                format!("sections {} and {} overlap", w[0].2, w[1].2),
                Some(w[1].2),
                Some(w[1].0),
            );
        }
    }
    Ok(Report {
        class: if is64 { "ELF64" } else { "ELF32" }.into(),
        endian: if endian == Endian::Little {
            "little"
        } else {
            "big"
        }
        .into(),
        machine,
        sections,
        symbols,
        relocations,
        diagnostics,
    })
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
        (62, 9) => ("x86_64", "R_X86_64_GOTPCREL"),
        (62, 10) => ("x86_64", "R_X86_64_32"),
        (62, 11) => ("x86_64", "R_X86_64_32S"),
        (183, 257) => ("aarch64", "R_AARCH64_ABS64"),
        (183, 258) => ("aarch64", "R_AARCH64_ABS32"),
        (183, 260) => ("aarch64", "R_AARCH64_PREL64"),
        (183, 261) => ("aarch64", "R_AARCH64_PREL32"),
        (183, 1025) => ("aarch64", "R_AARCH64_GLOB_DAT"),
        (183, 1026) => ("aarch64", "R_AARCH64_JUMP_SLOT"),
        (183, 1027) => ("aarch64", "R_AARCH64_RELATIVE"),
        _ => ("unknown", "unknown"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checked_in_fixtures_fail_or_decode_deterministically() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/");
        let good = std::fs::read(format!("{root}valid-empty.elf")).unwrap();
        let a = inspect(&good).unwrap();
        let b = inspect(&good).unwrap();
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert_eq!(a.class, "ELF64");
        for name in ["truncated.elf", "bad-section-table.elf"] {
            let bytes = std::fs::read(format!("{root}{name}")).unwrap();
            assert!(inspect(&bytes).is_err());
        }
    }
    #[test]
    fn malformed_headers_and_limits_return_bounded_errors() {
        assert_eq!(inspect(b"hello").unwrap_err().code, "invalid_magic");
        assert_eq!(
            inspect(b"\x7fELF\x02\x01").unwrap_err().code,
            "truncated_header"
        );
        let mut bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/fixtures/valid-empty.elf"
        ))
        .unwrap();
        bytes[60..62].copy_from_slice(&1u16.to_le_bytes());
        assert!(inspect(&bytes).is_err());
    }
    #[test]
    fn parses_both_byte_orders_and_classes() {
        for (class, endian) in [(1, 1), (2, 1), (2, 2)] {
            let mut b = vec![0u8; if class == 1 { 52 } else { 64 }];
            b[..4].copy_from_slice(b"\x7fELF");
            b[4] = class;
            b[5] = endian;
            b[6] = 1;
            if class == 1 {
                b[40..42].copy_from_slice(&(52u16).to_le_bytes());
                b[46..48].copy_from_slice(&(40u16).to_le_bytes());
            } else {
                b[52..54].copy_from_slice(&(64u16).to_le_bytes());
                b[58..60].copy_from_slice(&(64u16).to_le_bytes());
            }
            if endian == 2 {
                b[20..24].copy_from_slice(&1u32.to_be_bytes());
                if class == 1 {
                    b[40..42].copy_from_slice(&(52u16).to_be_bytes());
                    b[46..48].copy_from_slice(&(40u16).to_be_bytes());
                } else {
                    b[52..54].copy_from_slice(&(64u16).to_be_bytes());
                    b[58..60].copy_from_slice(&(64u16).to_be_bytes());
                }
            } else {
                b[20..24].copy_from_slice(&1u32.to_le_bytes());
            }
            let r = inspect(&b).unwrap();
            assert_eq!(r.sections.len(), 0);
        }
    }
}
