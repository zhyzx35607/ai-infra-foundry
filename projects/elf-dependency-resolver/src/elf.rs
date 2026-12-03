use std::fmt;

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const DT_NULL: i64 = 0;
const DT_NEEDED: i64 = 1;
const DT_STRTAB: i64 = 5;
const DT_STRSZ: i64 = 10;
const DT_SONAME: i64 = 14;
const DT_RPATH: i64 = 15;
const DT_RUNPATH: i64 = 29;
const MAX_PROGRAM_HEADERS: usize = 16_384;
const MAX_DYNAMIC_ENTRIES: usize = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfMetadata {
    pub class: u8,
    pub machine: u16,
    pub needed: Vec<String>,
    pub rpath: Option<String>,
    pub runpath: Option<String>,
    pub soname: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElfError {
    Truncated(&'static str),
    Invalid(&'static str),
    Unsupported(&'static str),
    Limit(&'static str),
}

impl fmt::Display for ElfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated(where_) => write!(f, "truncated ELF {where_}"),
            Self::Invalid(why) => write!(f, "invalid ELF: {why}"),
            Self::Unsupported(what) => write!(f, "unsupported ELF {what}"),
            Self::Limit(what) => write!(f, "ELF resource limit exceeded: {what}"),
        }
    }
}

impl std::error::Error for ElfError {}

#[derive(Clone, Copy)]
struct ProgramHeader {
    offset: u64,
    vaddr: u64,
    file_size: u64,
    mem_size: u64,
}

/// Parses the bounded, little-endian dynamic metadata needed for dependency analysis.
/// No inspected bytes are executed, mapped, or interpreted as host-native structures.
pub fn parse_elf(bytes: &[u8]) -> Result<ElfMetadata, ElfError> {
    let ident = bytes
        .get(..16)
        .ok_or(ElfError::Truncated("identification"))?;
    if &ident[..4] != b"\x7fELF" {
        return Err(ElfError::Invalid("bad magic"));
    }
    let class = ident[4];
    let (header_size, phoff_at, phentsize_at, phnum_at, phdr_size, dyn_entry_size) = match class {
        1 => (52usize, 28usize, 42usize, 44usize, 32usize, 8usize),
        2 => (64usize, 32usize, 54usize, 56usize, 56usize, 16usize),
        _ => return Err(ElfError::Unsupported("class (expected ELF32 or ELF64)")),
    };
    if ident[5] != 1 {
        return Err(ElfError::Unsupported("byte order (expected little-endian)"));
    }
    if ident[6] != 1 {
        return Err(ElfError::Unsupported("identification version"));
    }
    need(bytes, 0, header_size, "header")?;
    let machine = u16_at(bytes, 18, "machine field")?;
    if u32_at(bytes, 20, "header version")? != 1 {
        return Err(ElfError::Unsupported("header version"));
    }
    let declared_header_size = usize::from(u16_at(
        bytes,
        if class == 1 { 40 } else { 52 },
        "header size",
    )?);
    if declared_header_size < header_size {
        return Err(ElfError::Invalid(
            "header size is smaller than the ELF class header",
        ));
    }
    need(bytes, 0, declared_header_size, "declared header")?;

    let phoff = if class == 1 {
        u64::from(u32_at(bytes, phoff_at, "program-header offset")?)
    } else {
        u64_at(bytes, phoff_at, "program-header offset")?
    };
    let phentsize = usize::from(u16_at(bytes, phentsize_at, "program-header entry size")?);
    let phnum = usize::from(u16_at(bytes, phnum_at, "program-header count")?);
    if phnum == 0 {
        return Ok(empty_metadata(class, machine));
    }
    if phnum == usize::from(u16::MAX) {
        return Err(ElfError::Unsupported("extended program-header numbering"));
    }
    if phnum > MAX_PROGRAM_HEADERS {
        return Err(ElfError::Limit("program headers"));
    }
    if phentsize < phdr_size {
        return Err(ElfError::Invalid(
            "program-header entry is smaller than its class layout",
        ));
    }
    let table_offset = to_usize(phoff, "program-header offset")?;
    let table_size = phentsize
        .checked_mul(phnum)
        .ok_or(ElfError::Limit("program-header table"))?;
    need(bytes, table_offset, table_size, "program-header table")?;

    let mut loads = Vec::new();
    let mut dynamic = None;
    for index in 0..phnum {
        let offset = table_offset + index * phentsize;
        let kind = u32_at(bytes, offset, "program header")?;
        let (segment_offset, vaddr, file_size, mem_size) = if class == 1 {
            (
                u64::from(u32_at(bytes, offset + 4, "program-header file offset")?),
                u64::from(u32_at(bytes, offset + 8, "program-header virtual address")?),
                u64::from(u32_at(bytes, offset + 16, "program-header file size")?),
                u64::from(u32_at(bytes, offset + 20, "program-header memory size")?),
            )
        } else {
            (
                u64_at(bytes, offset + 8, "program-header file offset")?,
                u64_at(bytes, offset + 16, "program-header virtual address")?,
                u64_at(bytes, offset + 32, "program-header file size")?,
                u64_at(bytes, offset + 40, "program-header memory size")?,
            )
        };
        if kind == PT_LOAD || kind == PT_DYNAMIC {
            let file_offset = to_usize(segment_offset, "segment file offset")?;
            let file_len = to_usize(file_size, "segment file size")?;
            need(bytes, file_offset, file_len, "segment contents")?;
            if file_size > mem_size {
                return Err(ElfError::Invalid("segment file size exceeds memory size"));
            }
            let header = ProgramHeader {
                offset: segment_offset,
                vaddr,
                file_size,
                mem_size,
            };
            if kind == PT_LOAD {
                loads.push(header);
            } else if dynamic.replace(header).is_some() {
                return Err(ElfError::Invalid("multiple PT_DYNAMIC segments"));
            }
        }
    }

    let Some(dynamic) = dynamic else {
        return Ok(empty_metadata(class, machine));
    };
    let dynamic_offset = to_usize(dynamic.offset, "dynamic segment offset")?;
    let dynamic_size = to_usize(dynamic.file_size, "dynamic segment size")?;
    if dynamic_size % dyn_entry_size != 0 {
        return Err(ElfError::Invalid("dynamic segment has a partial entry"));
    }
    let entry_count = dynamic_size / dyn_entry_size;
    if entry_count > MAX_DYNAMIC_ENTRIES {
        return Err(ElfError::Limit("dynamic entries"));
    }
    let mut string_address = None;
    let mut string_size = None;
    let mut needed_offsets = Vec::new();
    let mut rpath_offset = None;
    let mut runpath_offset = None;
    let mut soname_offset = None;
    let mut terminated = false;
    for index in 0..entry_count {
        let offset = dynamic_offset + index * dyn_entry_size;
        let (tag, value) = if class == 1 {
            (
                i64::from(i32_at(bytes, offset, "dynamic tag")?),
                u64::from(u32_at(bytes, offset + 4, "dynamic value")?),
            )
        } else {
            (
                i64_at(bytes, offset, "dynamic tag")?,
                u64_at(bytes, offset + 8, "dynamic value")?,
            )
        };
        if tag == DT_NULL {
            terminated = true;
            break;
        }
        match tag {
            DT_NEEDED => needed_offsets.push(value),
            DT_STRTAB => string_address = Some(value),
            DT_STRSZ => string_size = Some(value),
            DT_RPATH => rpath_offset = Some(value),
            DT_RUNPATH => runpath_offset = Some(value),
            DT_SONAME => soname_offset = Some(value),
            _ => {}
        }
    }
    if !terminated {
        return Err(ElfError::Invalid("dynamic segment lacks DT_NULL"));
    }

    let has_string_references = !needed_offsets.is_empty()
        || rpath_offset.is_some()
        || runpath_offset.is_some()
        || soname_offset.is_some();
    if !has_string_references {
        return Ok(empty_metadata(class, machine));
    }
    let string_address =
        string_address.ok_or(ElfError::Invalid("string references without DT_STRTAB"))?;
    let string_size = to_usize(
        string_size.ok_or(ElfError::Invalid("string references without DT_STRSZ"))?,
        "string table size",
    )?;
    if string_size == 0 {
        return Err(ElfError::Invalid("empty dynamic string table"));
    }
    if string_size > bytes.len() {
        return Err(ElfError::Invalid("dynamic string table exceeds file size"));
    }
    let string_offset = map_vaddr(&loads, string_address, string_size)?;
    let strings = bytes
        .get(string_offset..string_offset + string_size)
        .ok_or(ElfError::Truncated("dynamic string table"))?;
    let mut needed = Vec::with_capacity(needed_offsets.len());
    for offset in needed_offsets {
        needed.push(dynamic_string(strings, offset)?);
    }
    let rpath = rpath_offset
        .map(|offset| dynamic_string(strings, offset))
        .transpose()?;
    let runpath = runpath_offset
        .map(|offset| dynamic_string(strings, offset))
        .transpose()?;
    let soname = soname_offset
        .map(|offset| dynamic_string(strings, offset))
        .transpose()?;
    Ok(ElfMetadata {
        class,
        machine,
        needed,
        rpath,
        runpath,
        soname,
    })
}

fn empty_metadata(class: u8, machine: u16) -> ElfMetadata {
    ElfMetadata {
        class,
        machine,
        needed: Vec::new(),
        rpath: None,
        runpath: None,
        soname: None,
    }
}

fn map_vaddr(loads: &[ProgramHeader], address: u64, size: usize) -> Result<usize, ElfError> {
    let size = u64::try_from(size).map_err(|_| ElfError::Limit("dynamic string table"))?;
    let mut mapped = None;
    for load in loads {
        if address < load.vaddr {
            continue;
        }
        let delta = address - load.vaddr;
        if delta > load.file_size || size > load.file_size - delta {
            continue;
        }
        if size > load.mem_size.saturating_sub(delta) {
            return Err(ElfError::Invalid(
                "dynamic string table exceeds load segment memory",
            ));
        }
        let file_offset = load
            .offset
            .checked_add(delta)
            .ok_or(ElfError::Invalid("load segment address overflow"))?;
        if mapped
            .replace(to_usize(file_offset, "dynamic string table offset")?)
            .is_some()
        {
            return Err(ElfError::Invalid(
                "dynamic string table maps through overlapping load segments",
            ));
        }
    }
    mapped.ok_or(ElfError::Invalid(
        "DT_STRTAB is not covered by a file-backed PT_LOAD segment",
    ))
}

fn dynamic_string(strings: &[u8], offset: u64) -> Result<String, ElfError> {
    let start = to_usize(offset, "dynamic string offset")?;
    let tail = strings
        .get(start..)
        .ok_or(ElfError::Invalid("dynamic string offset exceeds DT_STRSZ"))?;
    let end = tail
        .iter()
        .position(|byte| *byte == 0)
        .ok_or(ElfError::Invalid("unterminated dynamic string"))?;
    let value = std::str::from_utf8(&tail[..end])
        .map_err(|_| ElfError::Invalid("dynamic string is not UTF-8"))?;
    Ok(value.to_owned())
}

fn to_usize(value: u64, what: &'static str) -> Result<usize, ElfError> {
    usize::try_from(value).map_err(|_| ElfError::Limit(what))
}

fn need(bytes: &[u8], offset: usize, length: usize, what: &'static str) -> Result<(), ElfError> {
    let end = offset
        .checked_add(length)
        .ok_or(ElfError::Invalid("file offset overflow"))?;
    if end > bytes.len() {
        return Err(ElfError::Truncated(what));
    }
    Ok(())
}

fn u16_at(bytes: &[u8], offset: usize, what: &'static str) -> Result<u16, ElfError> {
    need(bytes, offset, 2, what)?;
    Ok(u16::from_le_bytes([bytes[offset], bytes[offset + 1]]))
}

fn u32_at(bytes: &[u8], offset: usize, what: &'static str) -> Result<u32, ElfError> {
    need(bytes, offset, 4, what)?;
    Ok(u32::from_le_bytes(
        bytes[offset..offset + 4].try_into().expect("checked width"),
    ))
}

fn i32_at(bytes: &[u8], offset: usize, what: &'static str) -> Result<i32, ElfError> {
    need(bytes, offset, 4, what)?;
    Ok(i32::from_le_bytes(
        bytes[offset..offset + 4].try_into().expect("checked width"),
    ))
}

fn u64_at(bytes: &[u8], offset: usize, what: &'static str) -> Result<u64, ElfError> {
    need(bytes, offset, 8, what)?;
    Ok(u64::from_le_bytes(
        bytes[offset..offset + 8].try_into().expect("checked width"),
    ))
}

fn i64_at(bytes: &[u8], offset: usize, what: &'static str) -> Result<i64, ElfError> {
    need(bytes, offset, 8, what)?;
    Ok(i64::from_le_bytes(
        bytes[offset..offset + 8].try_into().expect("checked width"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FixtureProgramHeader {
        kind: u32,
        offset: u64,
        vaddr: u64,
        file_size: u64,
        mem_size: u64,
    }

    fn fixture(class: u8) -> Vec<u8> {
        let header_size = if class == 1 { 52 } else { 64 };
        let phoff = header_size;
        let phsize = if class == 1 { 32 } else { 56 };
        let dynamic_offset = 0x100usize;
        let string_offset = 0x180usize;
        let strings = b"\0libalpha.so\0$ORIGIN/lib\0$ORIGIN/run\0program.so\0";
        let needed_offset = 1usize;
        let rpath_offset = needed_offset + b"libalpha.so\0".len();
        let runpath_offset = rpath_offset + b"$ORIGIN/lib\0".len();
        let soname_offset = runpath_offset + b"$ORIGIN/run\0".len();
        let mut bytes = vec![0u8; 0x200];
        bytes[..4].copy_from_slice(b"\x7fELF");
        bytes[4] = class;
        bytes[5] = 1;
        bytes[6] = 1;
        bytes[16..18].copy_from_slice(&3u16.to_le_bytes());
        bytes[18..20].copy_from_slice(&62u16.to_le_bytes());
        bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
        if class == 1 {
            bytes[28..32].copy_from_slice(&(phoff as u32).to_le_bytes());
            bytes[40..42].copy_from_slice(&(header_size as u16).to_le_bytes());
            bytes[42..44].copy_from_slice(&(phsize as u16).to_le_bytes());
            bytes[44..46].copy_from_slice(&2u16.to_le_bytes());
        } else {
            bytes[32..40].copy_from_slice(&(phoff as u64).to_le_bytes());
            bytes[52..54].copy_from_slice(&(header_size as u16).to_le_bytes());
            bytes[54..56].copy_from_slice(&(phsize as u16).to_le_bytes());
            bytes[56..58].copy_from_slice(&2u16.to_le_bytes());
        }
        let base = 0x400000u64;
        let image_size = bytes.len() as u64;
        write_phdr(
            &mut bytes,
            class,
            phoff,
            FixtureProgramHeader {
                kind: PT_LOAD,
                offset: 0,
                vaddr: base,
                file_size: image_size,
                mem_size: image_size,
            },
        );
        let dynamic_size = 7 * if class == 1 { 8 } else { 16 };
        write_phdr(
            &mut bytes,
            class,
            phoff + phsize,
            FixtureProgramHeader {
                kind: PT_DYNAMIC,
                offset: dynamic_offset as u64,
                vaddr: base + dynamic_offset as u64,
                file_size: dynamic_size as u64,
                mem_size: dynamic_size as u64,
            },
        );
        let entries = [
            (DT_STRTAB, base + string_offset as u64),
            (DT_STRSZ, strings.len() as u64),
            (DT_NEEDED, needed_offset as u64),
            (DT_RPATH, rpath_offset as u64),
            (DT_RUNPATH, runpath_offset as u64),
            (DT_SONAME, soname_offset as u64),
            (DT_NULL, 0),
        ];
        let entry_size = if class == 1 { 8 } else { 16 };
        for (index, (tag, value)) in entries.iter().enumerate() {
            let at = dynamic_offset + index * entry_size;
            if class == 1 {
                bytes[at..at + 4].copy_from_slice(&(*tag as i32).to_le_bytes());
                bytes[at + 4..at + 8].copy_from_slice(&(*value as u32).to_le_bytes());
            } else {
                bytes[at..at + 8].copy_from_slice(&tag.to_le_bytes());
                bytes[at + 8..at + 16].copy_from_slice(&value.to_le_bytes());
            }
        }
        bytes[string_offset..string_offset + strings.len()].copy_from_slice(strings);
        bytes
    }

    fn write_phdr(bytes: &mut [u8], class: u8, at: usize, header: FixtureProgramHeader) {
        bytes[at..at + 4].copy_from_slice(&header.kind.to_le_bytes());
        if class == 1 {
            bytes[at + 4..at + 8].copy_from_slice(&(header.offset as u32).to_le_bytes());
            bytes[at + 8..at + 12].copy_from_slice(&(header.vaddr as u32).to_le_bytes());
            bytes[at + 16..at + 20].copy_from_slice(&(header.file_size as u32).to_le_bytes());
            bytes[at + 20..at + 24].copy_from_slice(&(header.mem_size as u32).to_le_bytes());
        } else {
            bytes[at + 8..at + 16].copy_from_slice(&header.offset.to_le_bytes());
            bytes[at + 16..at + 24].copy_from_slice(&header.vaddr.to_le_bytes());
            bytes[at + 32..at + 40].copy_from_slice(&header.file_size.to_le_bytes());
            bytes[at + 40..at + 48].copy_from_slice(&header.mem_size.to_le_bytes());
        }
    }

    #[test]
    fn reads_dynamic_strings_from_both_elf_classes() {
        for class in [1, 2] {
            let parsed = parse_elf(&fixture(class)).unwrap();
            assert_eq!(parsed.class, class);
            assert_eq!(parsed.machine, 62);
            assert_eq!(parsed.needed, ["libalpha.so"]);
            assert_eq!(parsed.rpath.as_deref(), Some("$ORIGIN/lib"));
            assert_eq!(parsed.runpath.as_deref(), Some("$ORIGIN/run"));
            assert_eq!(parsed.soname.as_deref(), Some("program.so"));
        }
    }

    #[test]
    fn rejects_bad_endianness_truncation_and_unterminated_dynamic_section() {
        let mut bytes = fixture(2);
        bytes[5] = 2;
        assert!(matches!(parse_elf(&bytes), Err(ElfError::Unsupported(_))));
        assert!(matches!(
            parse_elf(&[0x7f, b'E', b'L', b'F']),
            Err(ElfError::Truncated(_))
        ));

        let mut bytes = fixture(2);
        let dynamic_offset = 0x100;
        bytes[dynamic_offset + 6 * 16..dynamic_offset + 7 * 16].fill(1);
        assert!(matches!(
            parse_elf(&bytes),
            Err(ElfError::Invalid("dynamic segment lacks DT_NULL"))
        ));
    }
}
