use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Field {
    pub name: String,
    pub number: i32,
    pub kind: i32,
    pub type_name: String,
    pub label: i32,
    pub oneof: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnumValue {
    pub name: String,
    pub number: i32,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Range {
    pub start: i32,
    pub end: i32,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    pub fields: BTreeMap<i32, Field>,
    pub reserved_ranges: Vec<Range>,
    pub reserved_names: BTreeSet<String>,
    pub oneofs: BTreeSet<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Enum {
    pub values: BTreeMap<String, EnumValue>,
    pub reserved_ranges: Vec<Range>,
    pub reserved_names: BTreeSet<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Service {
    pub methods: BTreeMap<String, (String, String, bool, bool)>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Schema {
    pub messages: BTreeMap<String, Message>,
    pub enums: BTreeMap<String, Enum>,
    pub services: BTreeMap<String, Service>,
}

fn varint(data: &[u8], at: &mut usize) -> Result<u64, String> {
    let mut value = 0u64;
    for shift in (0..70).step_by(7) {
        let b = *data.get(*at).ok_or("truncated varint")?;
        *at += 1;
        if shift == 63 && b > 1 {
            return Err("varint overflow".into());
        }
        value |= ((b & 127) as u64) << shift;
        if b < 128 {
            return Ok(value);
        }
    }
    Err("varint overflow".into())
}
fn fields(data: &[u8]) -> Result<Vec<(u32, u8, Vec<u8>)>, String> {
    let mut at = 0;
    let mut out = Vec::new();
    while at < data.len() {
        let key = varint(data, &mut at)?;
        let n = (key >> 3) as u32;
        let wt = (key & 7) as u8;
        if n == 0 {
            return Err("invalid protobuf field number zero".into());
        }
        let bytes = match wt {
            0 => varint(data, &mut at)?.to_le_bytes().to_vec(),
            1 => {
                let b = data.get(at..at + 8).ok_or("truncated fixed64")?.to_vec();
                at += 8;
                b
            }
            2 => {
                let len = varint(data, &mut at)? as usize;
                let b = data
                    .get(at..at.checked_add(len).ok_or("length overflow")?)
                    .ok_or("truncated length-delimited field")?
                    .to_vec();
                at += len;
                b
            }
            5 => {
                let b = data.get(at..at + 4).ok_or("truncated fixed32")?.to_vec();
                at += 4;
                b
            }
            _ => return Err(format!("unsupported protobuf wire type {wt}")),
        };
        out.push((n, wt, bytes));
    }
    Ok(out)
}
fn one(fs: &[(u32, u8, Vec<u8>)], n: u32) -> Option<&[u8]> {
    fs.iter()
        .find(|f| f.0 == n && f.1 == 2)
        .map(|f| f.2.as_slice())
}
fn many(fs: &[(u32, u8, Vec<u8>)], n: u32) -> impl Iterator<Item = &[u8]> {
    fs.iter()
        .filter(move |f| f.0 == n && f.1 == 2)
        .map(|f| f.2.as_slice())
}
fn number(fs: &[(u32, u8, Vec<u8>)], n: u32) -> Option<i32> {
    fs.iter()
        .find(|f| f.0 == n && f.1 == 0)
        .map(|f| u64::from_le_bytes(f.2[..8].try_into().unwrap()) as i32)
}
fn string(fs: &[(u32, u8, Vec<u8>)], n: u32) -> String {
    one(fs, n)
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default()
}
fn walk_message(prefix: &str, data: &[u8], schema: &mut Schema) -> Result<(), String> {
    let fs = fields(data)?;
    let short = string(&fs, 1);
    let full = if prefix.is_empty() {
        short.clone()
    } else {
        format!("{prefix}.{short}")
    };
    let oneof_names: Vec<String> = many(&fs, 8)
        .map(|x| fields(x).map(|f| string(&f, 1)))
        .collect::<Result<_, _>>()?;
    let mut msg = Message {
        fields: BTreeMap::new(),
        reserved_ranges: Vec::new(),
        reserved_names: BTreeSet::new(),
        oneofs: oneof_names.iter().cloned().collect(),
    };
    for raw in many(&fs, 2) {
        let f = fields(raw)?;
        let name = string(&f, 1);
        let field_number = number(&f, 3).ok_or("field descriptor missing number")?;
        let kind = number(&f, 5).unwrap_or(0);
        let type_name = string(&f, 6);
        let label = number(&f, 4).unwrap_or(1);
        let oi = number(&f, 9)
            .and_then(|x| usize::try_from(x).ok())
            .and_then(|i| oneof_names.get(i).cloned());
        if msg
            .fields
            .insert(
                field_number,
                Field {
                    name,
                    number: field_number,
                    kind,
                    type_name,
                    label,
                    oneof: oi,
                },
            )
            .is_some()
        {
            return Err(format!("duplicate field number in {full}"));
        }
    }
    for raw in many(&fs, 9) {
        let f = fields(raw)?;
        msg.reserved_ranges.push(Range {
            start: number(&f, 1).unwrap_or(0),
            end: number(&f, 2).unwrap_or(0) - 1,
        });
    }
    for raw in many(&fs, 10) {
        msg.reserved_names
            .insert(String::from_utf8_lossy(raw).into_owned());
    }
    if schema.messages.insert(full.clone(), msg).is_some() {
        return Err(format!("duplicate message {full}"));
    }
    for raw in many(&fs, 3) {
        walk_enum(&full, raw, schema)?;
    }
    for raw in many(&fs, 4) {
        walk_message(&full, raw, schema)?;
    }
    Ok(())
}
fn walk_enum(prefix: &str, data: &[u8], schema: &mut Schema) -> Result<(), String> {
    let fs = fields(data)?;
    let short = string(&fs, 1);
    let full = if prefix.is_empty() {
        short.clone()
    } else {
        format!("{prefix}.{short}")
    };
    let mut e = Enum {
        values: BTreeMap::new(),
        reserved_ranges: Vec::new(),
        reserved_names: BTreeSet::new(),
    };
    for raw in many(&fs, 2) {
        let v = fields(raw)?;
        let name = string(&v, 1);
        let number = number(&v, 2).unwrap_or(0);
        e.values.insert(name.clone(), EnumValue { name, number });
    }
    for raw in many(&fs, 4) {
        let r = fields(raw)?;
        e.reserved_ranges.push(Range {
            start: number(&r, 1).unwrap_or(0),
            end: number(&r, 2).unwrap_or(0) - 1,
        });
    }
    for raw in many(&fs, 5) {
        e.reserved_names
            .insert(String::from_utf8_lossy(raw).into_owned());
    }
    schema.enums.insert(full, e);
    Ok(())
}
fn walk_service(prefix: &str, data: &[u8], schema: &mut Schema) -> Result<(), String> {
    let fs = fields(data)?;
    let short = string(&fs, 1);
    let full = if prefix.is_empty() {
        short.clone()
    } else {
        format!("{prefix}.{short}")
    };
    let mut svc = Service {
        methods: BTreeMap::new(),
    };
    for raw in many(&fs, 2) {
        let m = fields(raw)?;
        let name = string(&m, 1);
        svc.methods.insert(
            name,
            (
                string(&m, 2),
                string(&m, 3),
                number(&m, 5).unwrap_or(0) != 0,
                number(&m, 6).unwrap_or(0) != 0,
            ),
        );
    }
    schema.services.insert(full, svc);
    Ok(())
}
pub fn load_descriptor_set(data: &[u8]) -> Result<Schema, String> {
    let fs = fields(data)?;
    let mut s = Schema {
        messages: BTreeMap::new(),
        enums: BTreeMap::new(),
        services: BTreeMap::new(),
    };
    for raw in many(&fs, 1) {
        let f = fields(raw)?;
        let package = string(&f, 2);
        for d in many(&f, 4) {
            walk_message(&package, d, &mut s)?;
        }
        for d in many(&f, 5) {
            walk_enum(&package, d, &mut s)?;
        }
        for d in many(&f, 6) {
            walk_service(&package, d, &mut s)?;
        }
    }
    Ok(s)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    Wire,
    Source,
    Strict,
}
impl std::str::FromStr for Policy {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "wire" => Ok(Self::Wire),
            "source" => Ok(Self::Source),
            "strict" => Ok(Self::Strict),
            _ => Err("policy must be wire, source, or strict".into()),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub path: String,
    pub message: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub compatible: bool,
    pub diagnostics: Vec<Diagnostic>,
}
fn emit(
    ds: &mut Vec<Diagnostic>,
    policy: Policy,
    code: &str,
    path: String,
    message: String,
    strict_only: bool,
) {
    ds.push(Diagnostic {
        code: code.into(),
        severity: if strict_only {
            Severity::Warning
        } else {
            Severity::Error
        },
        path,
        message,
    });
    let _ = policy;
}
fn in_ranges(rs: &[Range], n: i32) -> bool {
    rs.iter().any(|r| (r.start..=r.end).contains(&n))
}
pub fn compare(old: &Schema, new: &Schema, policy: Policy) -> Report {
    let mut ds = Vec::new();
    for (name, om) in &old.messages {
        let Some(nm) = new.messages.get(name) else {
            emit(
                &mut ds,
                policy,
                "MESSAGE_REMOVED",
                name.clone(),
                "message was removed".into(),
                false,
            );
            continue;
        };
        for (n, of) in &om.fields {
            if let Some(nf) = nm.fields.get(n) {
                let path = format!("{name}.{}", of.name);
                if of.name != nf.name {
                    emit(
                        &mut ds,
                        policy,
                        "FIELD_RENAMED",
                        path.clone(),
                        format!("field name changed to {} at number {n}", nf.name),
                        policy == Policy::Wire,
                    );
                }
                if of.kind != nf.kind || of.type_name != nf.type_name {
                    let compatible = wire_kind(of.kind) == wire_kind(nf.kind)
                        && wire_kind(of.kind).is_some()
                        && of.type_name.is_empty()
                        && nf.type_name.is_empty();
                    emit(
                        &mut ds,
                        policy,
                        if compatible {
                            "FIELD_TYPE_CHANGED"
                        } else {
                            "FIELD_WIRE_TYPE_CHANGED"
                        },
                        path.clone(),
                        format!(
                            "type changed from {}{} to {}{}",
                            kind_name(of.kind),
                            of.type_name,
                            kind_name(nf.kind),
                            nf.type_name
                        ),
                        compatible && policy != Policy::Strict,
                    );
                }
                if of.label != nf.label {
                    emit(
                        &mut ds,
                        policy,
                        "FIELD_CARDINALITY_CHANGED",
                        path.clone(),
                        format!("label changed from {} to {}", of.label, nf.label),
                        false,
                    );
                }
                if of.oneof != nf.oneof {
                    emit(
                        &mut ds,
                        policy,
                        "FIELD_ONEOF_CHANGED",
                        path,
                        format!(
                            "oneof membership changed from {:?} to {:?}",
                            of.oneof, nf.oneof
                        ),
                        false,
                    );
                }
            } else {
                let path = format!("{name}.{}", of.name);
                let moved = nm.fields.values().find(|f| f.name == of.name);
                emit(
                    &mut ds,
                    policy,
                    if moved.is_some() {
                        "FIELD_RENUMBERED"
                    } else {
                        "FIELD_REMOVED"
                    },
                    path,
                    if let Some(f) = moved {
                        format!("field number changed from {n} to {}", f.number)
                    } else {
                        format!("field number {n} was removed")
                    },
                    false,
                );
            }
        }
        for (n, nf) in &nm.fields {
            if !om.fields.contains_key(n) {
                let path = format!("{name}.{}", nf.name);
                if in_ranges(&om.reserved_ranges, *n) || om.reserved_names.contains(&nf.name) {
                    emit(
                        &mut ds,
                        policy,
                        "RESERVED_FIELD_REUSED",
                        path,
                        "candidate reuses a reserved number or name".into(),
                        false,
                    );
                } else if policy == Policy::Strict {
                    emit(
                        &mut ds,
                        policy,
                        "FIELD_ADDED",
                        path,
                        "field was added".into(),
                        true,
                    );
                }
            }
        }
        for f in nm.fields.values() {
            if in_ranges(&nm.reserved_ranges, f.number) || nm.reserved_names.contains(&f.name) {
                emit(
                    &mut ds,
                    policy,
                    "RESERVED_FIELD_CONFLICT",
                    format!("{name}.{}", f.name),
                    "field conflicts with candidate reservation".into(),
                    false,
                );
            }
        }
    }
    for (name, oe) in &old.enums {
        if let Some(ne) = new.enums.get(name) {
            for (vn, ov) in &oe.values {
                match ne.values.get(vn) {
                    Some(nv) if nv.number != ov.number => emit(
                        &mut ds,
                        policy,
                        "ENUM_VALUE_RENUMBERED",
                        format!("{name}.{vn}"),
                        format!("number changed from {} to {}", ov.number, nv.number),
                        false,
                    ),
                    None => emit(
                        &mut ds,
                        policy,
                        "ENUM_VALUE_REMOVED",
                        format!("{name}.{vn}"),
                        "enum value was removed".into(),
                        false,
                    ),
                    _ => {}
                }
            }
            for (vn, nv) in &ne.values {
                if !oe.values.contains_key(vn) {
                    let reused = oe.values.values().any(|v| v.number == nv.number)
                        || in_ranges(&oe.reserved_ranges, nv.number)
                        || oe.reserved_names.contains(vn);
                    emit(
                        &mut ds,
                        policy,
                        if reused {
                            "ENUM_NUMBER_REUSED"
                        } else {
                            "ENUM_VALUE_ADDED"
                        },
                        format!("{name}.{vn}"),
                        if reused {
                            "enum number or name was reused".into()
                        } else {
                            "enum value was added".into()
                        },
                        !reused && policy != Policy::Strict,
                    );
                }
            }
        } else {
            emit(
                &mut ds,
                policy,
                "ENUM_REMOVED",
                name.clone(),
                "enum was removed".into(),
                false,
            )
        }
    }
    for (name, os) in &old.services {
        if let Some(ns) = new.services.get(name) {
            for (mn, (input, output, cs, ss)) in &os.methods {
                if let Some((ni, no, ncs, nss)) = ns.methods.get(mn) {
                    if input != ni || output != no || cs != ncs || ss != nss {
                        emit(
                            &mut ds,
                            policy,
                            "SERVICE_METHOD_CHANGED",
                            format!("{name}.{mn}"),
                            "method input, output, or streaming mode changed".into(),
                            false,
                        )
                    }
                } else {
                    emit(
                        &mut ds,
                        policy,
                        "SERVICE_METHOD_REMOVED",
                        format!("{name}.{mn}"),
                        "method was removed".into(),
                        false,
                    )
                }
            }
        } else {
            emit(
                &mut ds,
                policy,
                "SERVICE_REMOVED",
                name.clone(),
                "service was removed".into(),
                false,
            )
        }
    }
    ds.sort_by(|a, b| (&a.path, &a.code, &a.message).cmp(&(&b.path, &b.code, &b.message)));
    let compatible = !ds.iter().any(|d| d.severity == Severity::Error);
    Report {
        compatible,
        diagnostics: ds,
    }
}
fn wire_kind(k: i32) -> Option<i32> {
    match k {
        1 | 6 | 16 => Some(1),
        2 | 7 | 15 => Some(5),
        9 | 12 => Some(2),
        3 | 4 | 5 | 13 | 14 | 17 | 18 | 8 => Some(0),
        _ => None,
    }
}
fn kind_name(k: i32) -> &'static str {
    match k {
        1 => "double",
        2 => "float",
        3 => "int64",
        4 => "uint64",
        5 => "int32",
        6 => "fixed64",
        7 => "fixed32",
        8 => "bool",
        9 => "string",
        10 => "message",
        11 => "message",
        12 => "bytes",
        13 => "uint32",
        14 => "enum",
        15 => "sfixed32",
        16 => "sfixed64",
        17 => "sint32",
        18 => "sint64",
        _ => "unknown",
    }
}
