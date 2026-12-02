use serde_json::{json, Value};
use std::collections::{BTreeSet, VecDeque};
use std::fmt;

const MAX_FILE: usize = 64 * 1024 * 1024;
const SHT_SYMTAB: u32 = 2;
const SHT_RELA: u32 = 4;
const SHT_REL: u32 = 9;
const SHT_DYNSYM: u32 = 11;
const SHT_NOBITS: u32 = 8;
const SHT_STRTAB: u32 = 3;

#[derive(Debug, Clone)]
pub struct AuditError(pub String);
impl fmt::Display for AuditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for AuditError {}
type Result<T> = std::result::Result<T, AuditError>;

#[derive(Clone, Debug, Default)]
pub struct Policy {
    pub allow_helpers: Option<BTreeSet<u32>>,
    pub deny_helpers: BTreeSet<u32>,
    pub allow_map_types: Option<BTreeSet<u32>>,
    pub deny_map_types: BTreeSet<u32>,
    pub allow_program_sections: Option<Vec<String>>,
    pub deny_program_sections: Vec<String>,
    pub allowed_licenses: Option<Vec<String>>,
    pub required_license: Option<String>,
}

impl Policy {
    pub fn from_json(value: &Value) -> Result<Self> {
        let object = value
            .as_object()
            .ok_or_else(|| AuditError("policy must be a JSON object".into()))?;
        fn numbers(object: &serde_json::Map<String, Value>, key: &str) -> Result<BTreeSet<u32>> {
            let Some(value) = object.get(key) else {
                return Ok(BTreeSet::new());
            };
            value
                .as_array()
                .ok_or_else(|| AuditError(format!("{key} must be an array")))?
                .iter()
                .map(|n| {
                    n.as_u64()
                        .and_then(|x| u32::try_from(x).ok())
                        .ok_or_else(|| AuditError(format!("{key} entries must be u32 integers")))
                })
                .collect()
        }
        fn strings(
            object: &serde_json::Map<String, Value>,
            key: &str,
        ) -> Result<Option<Vec<String>>> {
            let Some(value) = object.get(key) else {
                return Ok(None);
            };
            Ok(Some(
                value
                    .as_array()
                    .ok_or_else(|| AuditError(format!("{key} must be an array")))?
                    .iter()
                    .map(|s| {
                        s.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| AuditError(format!("{key} entries must be strings")))
                    })
                    .collect::<Result<Vec<_>>>()?,
            ))
        }
        Ok(Self {
            allow_helpers: if object.contains_key("allow_helpers") {
                Some(numbers(object, "allow_helpers")?)
            } else {
                None
            },
            deny_helpers: numbers(object, "deny_helpers")?,
            allow_map_types: if object.contains_key("allow_map_types") {
                Some(numbers(object, "allow_map_types")?)
            } else {
                None
            },
            deny_map_types: numbers(object, "deny_map_types")?,
            allow_program_sections: strings(object, "allow_program_sections")?,
            deny_program_sections: strings(object, "deny_program_sections")?.unwrap_or_default(),
            allowed_licenses: strings(object, "allowed_licenses")?,
            required_license: object
                .get("required_license")
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| AuditError("required_license must be a string".into()))
                })
                .transpose()?,
        })
    }
}

#[derive(Clone)]
struct Section {
    name: String,
    kind: u32,
    flags: u64,
    offset: usize,
    size: usize,
    link: usize,
    info: usize,
    entsize: usize,
}
#[derive(Clone)]
struct Symbol {
    name: String,
    section: usize,
}
#[derive(Clone, Copy)]
struct Insn {
    code: u8,
    src: u8,
    off: i16,
    imm: i32,
}

fn bytes(data: &[u8], offset: usize, size: usize) -> Result<&[u8]> {
    let end = offset
        .checked_add(size)
        .ok_or_else(|| AuditError("offset overflow".into()))?;
    data.get(offset..end)
        .ok_or_else(|| AuditError("ELF structure extends beyond file".into()))
}
fn u16at(data: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        bytes(data, offset, 2)?.try_into().unwrap(),
    ))
}
fn u32at(data: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        bytes(data, offset, 4)?.try_into().unwrap(),
    ))
}
fn u64at(data: &[u8], offset: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(
        bytes(data, offset, 8)?.try_into().unwrap(),
    ))
}
fn as_usize(value: u64) -> Result<usize> {
    usize::try_from(value).map_err(|_| AuditError("ELF offset does not fit address space".into()))
}
fn cstr(data: &[u8], offset: u32) -> Result<String> {
    let rest = data
        .get(offset as usize..)
        .ok_or_else(|| AuditError("string offset out of bounds".into()))?;
    let end = rest
        .iter()
        .position(|b| *b == 0)
        .ok_or_else(|| AuditError("unterminated ELF string".into()))?;
    Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
}

pub fn audit(data: &[u8], policy: &Policy) -> Result<Value> {
    if data.len() > MAX_FILE {
        return Err(AuditError("file exceeds 64 MiB limit".into()));
    }
    let ident = bytes(data, 0, 16)?;
    if ident[..4] != *b"\x7fELF" || ident[4] != 2 || ident[5] != 1 || ident[6] != 1 {
        return Err(AuditError(
            "expected ELF64 little-endian version 1 object".into(),
        ));
    }
    if u16at(data, 18)? != 247 {
        return Err(AuditError("ELF machine is not EM_BPF".into()));
    }
    let shoff = as_usize(u64at(data, 40)?)?;
    let shentsize = u16at(data, 58)? as usize;
    let shnum = u16at(data, 60)? as usize;
    let shstrndx = u16at(data, 62)? as usize;
    if shentsize < 64 || shnum == 0 || shstrndx >= shnum {
        return Err(AuditError("invalid section header table".into()));
    }
    bytes(
        data,
        shoff,
        shentsize
            .checked_mul(shnum)
            .ok_or_else(|| AuditError("section table overflow".into()))?,
    )?;
    let mut raw = Vec::with_capacity(shnum);
    for i in 0..shnum {
        let p = shoff + i * shentsize;
        raw.push((
            u32at(data, p)?,
            u32at(data, p + 4)?,
            u64at(data, p + 8)?,
            u64at(data, p + 24)?,
            u64at(data, p + 32)?,
            u32at(data, p + 40)? as usize,
            u32at(data, p + 44)? as usize,
            u64at(data, p + 56)?,
        ));
    }
    let names_header = raw[shstrndx];
    if names_header.1 != SHT_STRTAB {
        return Err(AuditError(
            "section-name index does not reference a string table".into(),
        ));
    }
    let section_names = bytes(data, as_usize(names_header.3)?, as_usize(names_header.4)?)?;
    let mut sections = Vec::with_capacity(shnum);
    for (name, kind, flags, offset, size, link, info, entsize) in raw {
        let offset = as_usize(offset)?;
        let size = as_usize(size)?;
        if kind != SHT_NOBITS {
            bytes(data, offset, size)?;
        }
        sections.push(Section {
            name: cstr(section_names, name)?,
            kind,
            flags,
            offset,
            size,
            link,
            info,
            entsize: as_usize(entsize)?,
        });
    }
    let mut symbols = Vec::new();
    for section in &sections {
        if section.kind != SHT_SYMTAB && section.kind != SHT_DYNSYM {
            continue;
        }
        if section.link >= sections.len()
            || section.entsize < 24
            || section.size % section.entsize != 0
        {
            return Err(AuditError("invalid symbol table".into()));
        }
        let strings = &sections[section.link];
        if strings.kind != SHT_STRTAB {
            return Err(AuditError("symbol table link is not a string table".into()));
        }
        let string_data = bytes(data, strings.offset, strings.size)?;
        for p in (section.offset..section.offset + section.size).step_by(section.entsize) {
            symbols.push(Symbol {
                name: cstr(string_data, u32at(data, p)?)?,
                section: u16at(data, p + 6)? as usize,
            });
        }
    }
    let mut relocations: Vec<(usize, u64, u32, usize)> = Vec::new();
    for section in &sections {
        if section.kind != SHT_REL && section.kind != SHT_RELA {
            continue;
        }
        let width = if section.kind == SHT_REL { 16 } else { 24 };
        if section.entsize < width
            || section.size % section.entsize != 0
            || section.info >= sections.len()
            || section.link >= sections.len()
        {
            return Err(AuditError("invalid relocation section".into()));
        }
        for p in (section.offset..section.offset + section.size).step_by(section.entsize) {
            let offset = u64at(data, p)?;
            let info = u64at(data, p + 8)?;
            let symbol = (info >> 32) as usize;
            let kind = info as u32;
            if symbol >= symbols.len() {
                return Err(AuditError("relocation symbol index out of bounds".into()));
            }
            relocations.push((section.info, offset, kind, symbol));
        }
    }
    let license = sections.iter().find(|s| s.name == "license").map(|s| {
        String::from_utf8_lossy(bytes(data, s.offset, s.size).unwrap_or_default())
            .trim_end_matches('\0')
            .to_owned()
    });
    let mut programs = Vec::new();
    let mut all_helpers = BTreeSet::new();
    let mut all_maps = BTreeSet::new();
    let mut violations = Vec::new();
    for (section_index, section) in sections.iter().enumerate() {
        if section.kind != 1 || section.flags & 4 == 0 || section.size == 0 {
            continue;
        }
        if section.size % 8 != 0 {
            return Err(AuditError(format!(
                "program section {} has truncated instruction",
                section.name
            )));
        }
        if policy
            .allow_program_sections
            .as_ref()
            .is_some_and(|patterns| !patterns.iter().any(|p| section.name.starts_with(p)))
            || policy
                .deny_program_sections
                .iter()
                .any(|p| section.name.starts_with(p))
        {
            violations.push(format!("program section {} is disallowed", section.name));
        }
        let mut instructions = Vec::new();
        let mut offset = 0;
        while offset < section.size {
            let b = bytes(data, section.offset + offset, 8)?;
            let instruction = Insn {
                code: b[0],
                src: b[1] >> 4,
                off: i16::from_le_bytes([b[2], b[3]]),
                imm: i32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            };
            instructions.push(instruction);
            if instruction.code == 0x18 {
                if offset + 16 > section.size {
                    return Err(AuditError(format!(
                        "truncated 64-bit instruction in {}",
                        section.name
                    )));
                }
                let second = bytes(data, section.offset + offset + 8, 8)?;
                if second[0] != 0 {
                    return Err(AuditError(format!(
                        "malformed 64-bit instruction in {}",
                        section.name
                    )));
                }
                instructions.push(Insn {
                    code: 0,
                    src: 0,
                    off: 0,
                    imm: 0,
                });
                offset += 16;
            } else {
                offset += 8;
            }
        }
        let mut pending = VecDeque::from([0usize]);
        let mut visited = BTreeSet::new();
        let mut helpers = BTreeSet::new();
        let mut helper_calls = Vec::new();
        let mut exits = BTreeSet::new();
        while let Some(pc) = pending.pop_front() {
            if pc >= instructions.len() {
                return Err(AuditError(format!(
                    "control-flow target outside {}",
                    section.name
                )));
            }
            if !visited.insert(pc) {
                continue;
            }
            let ins = instructions[pc];
            let class = ins.code & 7;
            let operation = ins.code & 0xf0;
            if ins.code == 0x95 {
                exits.insert(pc);
                continue;
            }
            if class == 5 || class == 6 {
                if operation == 0x80 && ins.src == 0 {
                    if ins.imm < 0 {
                        return Err(AuditError(format!(
                            "negative helper id at instruction {pc}"
                        )));
                    }
                    helpers.insert(ins.imm as u32);
                    helper_calls.push((pc, ins.imm as u32));
                    pending.push_back(pc + 1);
                } else if operation == 0x00 {
                    let target = (pc as i64) + 1 + ins.off as i64;
                    if target < 0 || target as usize >= instructions.len() {
                        return Err(AuditError(format!(
                            "jump target out of range at instruction {pc}"
                        )));
                    }
                    pending.push_back(target as usize);
                    if ins.code == 0x05 {
                        pending.push_back(pc + 1);
                    }
                } else {
                    let target = (pc as i64) + 1 + ins.off as i64;
                    if target < 0 || target as usize >= instructions.len() {
                        return Err(AuditError(format!(
                            "jump target out of range at instruction {pc}"
                        )));
                    }
                    pending.push_back(target as usize);
                    pending.push_back(pc + 1);
                }
            } else {
                pending.push_back(pc + 1);
            }
        }
        for helper in &helpers {
            all_helpers.insert(*helper);
            if policy.deny_helpers.contains(helper)
                || policy
                    .allow_helpers
                    .as_ref()
                    .is_some_and(|allowed| !allowed.contains(helper))
            {
                violations.push(format!("helper {helper} is disallowed in {}", section.name));
            }
        }
        let mut map_names = BTreeSet::new();
        for (target, relocation_offset, kind, symbol_index) in
            relocations.iter().filter(|r| r.0 == section_index)
        {
            let _ = target;
            if *relocation_offset as usize >= section.size || *relocation_offset % 8 != 0 {
                return Err(AuditError(format!(
                    "invalid relocation offset in {}",
                    section.name
                )));
            }
            if *kind != 1 {
                return Err(AuditError(format!(
                    "unsupported eBPF relocation type {kind}"
                )));
            }
            if let Some(symbol) = symbols.get(*symbol_index) {
                if symbol.section > 0 && symbol.section < sections.len() {
                    let map_section = &sections[symbol.section];
                    if map_section.name.contains("maps")
                        || map_section.name == ".bss"
                        || map_section.name == ".data"
                    {
                        map_names.insert(symbol.name.clone());
                        all_maps.insert(symbol.name.clone());
                    }
                }
            }
        }
        programs.push(json!({"section":section.name,"instruction_count":instructions.len(),"reachable_instructions":visited.len(),"helper_calls":helper_calls.iter().map(|(pc,id)|json!({"instruction":pc,"id":id,"name":helper_name(*id)})).collect::<Vec<_>>(),"map_references":map_names,"exit_instructions":exits,"reachable_exit_count":exits.len()}));
    }
    if let Some(value) = &license {
        if policy
            .allowed_licenses
            .as_ref()
            .is_some_and(|allowed| !allowed.iter().any(|v| v == value))
        {
            violations.push(format!("license {value:?} is not allowed"));
        }
        if policy
            .required_license
            .as_ref()
            .is_some_and(|required| required != value)
        {
            violations.push("required license does not match".into());
        }
    } else if policy.required_license.is_some() || policy.allowed_licenses.is_some() {
        violations.push("license metadata is missing".into());
    }
    let mut map_sections = Vec::new();
    for section in &sections {
        if section.name == "maps" || section.name == ".maps" {
            map_sections.push(json!({"section":section.name,"size":section.size}));
            for index in 0..section.size / 20 {
                let map_type = u32at(data, section.offset + index * 20)?;
                if policy.deny_map_types.contains(&map_type)
                    || policy
                        .allow_map_types
                        .as_ref()
                        .is_some_and(|allowed| !allowed.contains(&map_type))
                {
                    violations.push(format!("map type {map_type} is disallowed"));
                }
            }
        }
    }
    Ok(
        json!({"schema_version":1,"object":{"format":"ELF64","machine":"EM_BPF","size":data.len()},"license":license,"programs":programs,"maps":{"sections":map_sections,"references":all_maps},"helpers_seen":all_helpers,"violations":violations,"clean":violations.is_empty()}),
    )
}

fn helper_name(id: u32) -> String {
    match id {
        1 => "map_lookup_elem",
        2 => "map_update_elem",
        3 => "map_delete_elem",
        4 => "probe_read",
        5 => "ktime_get_ns",
        6 => "trace_printk",
        7 => "get_prandom_u32",
        8 => "get_smp_processor_id",
        12 => "tail_call",
        14 => "get_current_pid_tgid",
        25 => "perf_event_output",
        113 => "probe_read_user",
        114 => "probe_read_kernel",
        130 => "ringbuf_output",
        131 => "ringbuf_reserve",
        132 => "ringbuf_submit",
        133 => "ringbuf_discard",
        _ => return format!("unknown_{id}"),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(program: &[u8]) -> Vec<u8> {
        let names = b"\0.shstrtab\0prog\0license\0";
        let names_offset = 64;
        let program_offset = names_offset + names.len();
        let license_offset = program_offset + program.len();
        let section_offset = (license_offset + 4 + 7) & !7;
        let mut data = vec![0; section_offset + 4 * 64];
        data[..4].copy_from_slice(b"\x7fELF");
        data[4] = 2;
        data[5] = 1;
        data[6] = 1;
        data[16..18].copy_from_slice(&1u16.to_le_bytes());
        data[18..20].copy_from_slice(&247u16.to_le_bytes());
        data[20..24].copy_from_slice(&1u32.to_le_bytes());
        data[40..48].copy_from_slice(&(section_offset as u64).to_le_bytes());
        data[52..54].copy_from_slice(&64u16.to_le_bytes());
        data[58..60].copy_from_slice(&64u16.to_le_bytes());
        data[60..62].copy_from_slice(&4u16.to_le_bytes());
        data[62..64].copy_from_slice(&1u16.to_le_bytes());
        data[names_offset..names_offset + names.len()].copy_from_slice(names);
        data[program_offset..program_offset + program.len()].copy_from_slice(program);
        data[license_offset..license_offset + 4].copy_from_slice(b"GPL\0");
        section(
            &mut data,
            section_offset + 64,
            1,
            3,
            0,
            names_offset,
            names.len(),
        );
        section(
            &mut data,
            section_offset + 128,
            11,
            1,
            6,
            program_offset,
            program.len(),
        );
        section(&mut data, section_offset + 192, 16, 1, 2, license_offset, 4);
        data
    }

    fn section(
        data: &mut [u8],
        p: usize,
        name: u32,
        kind: u32,
        flags: u64,
        offset: usize,
        size: usize,
    ) {
        data[p..p + 4].copy_from_slice(&name.to_le_bytes());
        data[p + 4..p + 8].copy_from_slice(&kind.to_le_bytes());
        data[p + 8..p + 16].copy_from_slice(&flags.to_le_bytes());
        data[p + 24..p + 32].copy_from_slice(&(offset as u64).to_le_bytes());
        data[p + 32..p + 40].copy_from_slice(&(size as u64).to_le_bytes());
    }

    fn insn(code: u8, src: u8, imm: i32) -> [u8; 8] {
        let mut value = [0; 8];
        value[0] = code;
        value[1] = src << 4;
        value[4..8].copy_from_slice(&imm.to_le_bytes());
        value
    }

    #[test]
    fn reports_helper_and_exit_and_applies_deny_policy() {
        let mut program = insn(0x85, 0, 99).to_vec();
        program.extend(insn(0x95, 0, 0));
        let input = fixture(&program);
        let report = audit(&input, &Policy::default()).unwrap();
        assert_eq!(report["programs"][0]["helper_calls"][0]["id"], 99);
        assert_eq!(report["programs"][0]["reachable_exit_count"], 1);

        let policy = Policy {
            deny_helpers: BTreeSet::from([99]),
            ..Policy::default()
        };
        let denied = audit(&input, &policy).unwrap();
        assert_eq!(denied["clean"], false);
    }

    #[test]
    fn rejects_truncated_instruction_and_out_of_range_relocation_symbol() {
        assert!(audit(&fixture(&[0; 9]), &Policy::default()).is_err());
        let mut input = fixture(&insn(0x95, 0, 0));
        let sections = u64at(&input, 40).unwrap() as usize;
        let relocation_header = sections + 3 * 64;
        input[relocation_header + 4..relocation_header + 8]
            .copy_from_slice(&SHT_RELA.to_le_bytes());
        input[relocation_header + 32..relocation_header + 40].copy_from_slice(&24u64.to_le_bytes());
        input[relocation_header + 40..relocation_header + 44].copy_from_slice(&0u32.to_le_bytes());
        input[relocation_header + 44..relocation_header + 48].copy_from_slice(&0u32.to_le_bytes());
        input[relocation_header + 56..relocation_header + 64].copy_from_slice(&24u64.to_le_bytes());
        assert!(audit(&input, &Policy::default()).is_err());
    }
}
