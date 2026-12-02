use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_ITEMS: usize = 200_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schema {
    pub messages: BTreeMap<String, Message>,
    pub enums: BTreeMap<String, Enum>,
    pub services: BTreeMap<String, Service>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub fields: BTreeMap<i32, Field>,
    pub reserved_numbers: BTreeSet<i32>,
    pub reserved_names: BTreeSet<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub number: i32,
    pub kind: i32,
    pub label: i32,
    pub type_name: String,
    pub oneof: Option<i32>,
    pub packed: Option<bool>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Enum {
    pub values: BTreeMap<i32, String>,
    pub reserved_numbers: BTreeSet<i32>,
    pub reserved_names: BTreeSet<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    pub methods: BTreeMap<String, (String, String, bool, bool)>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub severity: Severity,
    pub path: String,
    pub before: String,
    pub after: String,
    pub message: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Breaking,
    Warning,
    Info,
}

#[derive(Default)]
struct Fields(BTreeMap<u32, Vec<Vec<u8>>>);
fn varint(data: &[u8], pos: &mut usize) -> Result<u64, Error> {
    let mut value = 0u64;
    for shift in (0..70).step_by(7) {
        let b = *data
            .get(*pos)
            .ok_or_else(|| Error("truncated varint".into()))?;
        *pos += 1;
        if shift == 63 && b > 1 {
            return Err(Error("varint overflow".into()));
        }
        value |= u64::from(b & 0x7f)
            .checked_shl(shift)
            .ok_or_else(|| Error("varint overflow".into()))?;
        if b < 128 {
            return Ok(value);
        }
    }
    Err(Error("varint overflow".into()))
}
fn wire(data: &[u8]) -> Result<Fields, Error> {
    let mut p = 0;
    let mut out = Fields::default();
    while p < data.len() {
        let key = varint(data, &mut p)?;
        let n = (key >> 3) as u32;
        if n == 0 {
            return Err(Error("invalid protobuf field number".into()));
        }
        let w = key & 7;
        let v = match w {
            0 => {
                let start = p;
                varint(data, &mut p)?;
                data[start..p].to_vec()
            }
            1 => {
                let e = p
                    .checked_add(8)
                    .filter(|e| *e <= data.len())
                    .ok_or_else(|| Error("truncated fixed64".into()))?;
                let x = data[p..e].to_vec();
                p = e;
                x
            }
            2 => {
                let len = usize::try_from(varint(data, &mut p)?)
                    .map_err(|_| Error("length overflow".into()))?;
                let e = p
                    .checked_add(len)
                    .filter(|e| *e <= data.len())
                    .ok_or_else(|| Error("truncated length-delimited field".into()))?;
                let x = data[p..e].to_vec();
                p = e;
                x
            }
            5 => {
                let e = p
                    .checked_add(4)
                    .filter(|e| *e <= data.len())
                    .ok_or_else(|| Error("truncated fixed32".into()))?;
                let x = data[p..e].to_vec();
                p = e;
                x
            }
            _ => return Err(Error("unsupported protobuf wire type".into())),
        };
        out.0.entry(n).or_default().push(v);
        if out.0.values().map(Vec::len).sum::<usize>() > MAX_ITEMS {
            return Err(Error("descriptor item limit exceeded".into()));
        }
    }
    Ok(out)
}
fn vals(f: &Fields, n: u32) -> impl Iterator<Item = &[u8]> {
    f.0.get(&n).into_iter().flatten().map(|v| v.as_slice())
}
fn num(f: &Fields, n: u32) -> i64 {
    vals(f, n)
        .next()
        .map(|v| {
            let mut p = 0;
            varint(v, &mut p).unwrap_or(0) as i64
        })
        .unwrap_or(0)
}
fn required_num(f: &Fields, n: u32, label: &str) -> Result<i64, Error> {
    let raw = vals(f, n)
        .next()
        .ok_or_else(|| Error(format!("missing {label}")))?;
    let mut p = 0;
    let value = varint(raw, &mut p)?;
    if p != raw.len() {
        return Err(Error(format!("invalid {label}")));
    }
    Ok(value as i64)
}
fn strval(f: &Fields, n: u32) -> String {
    vals(f, n)
        .next()
        .and_then(|x| String::from_utf8(x.to_vec()).ok())
        .unwrap_or_default()
}
fn required_str(f: &Fields, n: u32, label: &str) -> Result<String, Error> {
    let raw = vals(f, n)
        .next()
        .ok_or_else(|| Error(format!("missing {label}")))?;
    String::from_utf8(raw.to_vec()).map_err(|_| Error(format!("invalid UTF-8 in {label}")))
}
fn nested(f: &Fields, n: u32) -> Result<Vec<Fields>, Error> {
    vals(f, n).map(wire).collect()
}
fn add_ranges(out: &mut BTreeSet<i32>, ranges: Vec<Fields>) -> Result<(), Error> {
    for r in ranges {
        let a = required_num(&r, 1, "reserved range start")?;
        let b = required_num(&r, 2, "reserved range end")?;
        if a < 1 || b < a || b - a > MAX_ITEMS as i64 || b > 536_870_912 {
            return Err(Error("invalid or excessive reserved range".into()));
        }
        for n in a..b {
            out.insert(n as i32);
        }
    }
    Ok(())
}
fn message(f: &Fields, prefix: &str, s: &mut Schema) -> Result<(), Error> {
    let name = required_str(f, 1, "message name")?;
    let path = if prefix.is_empty() {
        name
    } else {
        format!("{prefix}.{name}")
    };
    let mut m = Message {
        fields: BTreeMap::new(),
        reserved_numbers: BTreeSet::new(),
        reserved_names: vals(f, 10)
            .filter_map(|x| String::from_utf8(x.to_vec()).ok())
            .collect(),
    };
    for ff in nested(f, 2)? {
        let number = required_num(&ff, 3, "field number")? as i32;
        if number <= 0 || number > 536_870_911 {
            return Err(Error(format!("invalid field number at {path}")));
        }
        let label = num(&ff, 4) as i32;
        let field = Field {
            name: required_str(&ff, 1, "field name")?,
            number,
            kind: required_num(&ff, 5, "field type")? as i32,
            label,
            type_name: strval(&ff, 6),
            oneof: ff.0.get(&9).map(|_| num(&ff, 9) as i32),
            packed: nested(&ff, 8)?.first().map(|o| num(o, 2) != 0),
        };
        if m.fields.insert(number, field).is_some() {
            return Err(Error(format!("duplicate field number at {path}")));
        }
    }
    add_ranges(&mut m.reserved_numbers, nested(f, 9)?)?;
    if s.messages.insert(path.clone(), m).is_some() {
        return Err(Error(format!("duplicate message {path}")));
    }
    for child in nested(f, 3)? {
        message(&child, &path, s)?
    }
    for en in nested(f, 4)? {
        enum_desc(&en, &path, s)?
    }
    Ok(())
}
fn enum_desc(f: &Fields, prefix: &str, s: &mut Schema) -> Result<(), Error> {
    let name = required_str(f, 1, "enum name")?;
    let path = format!("{prefix}.{name}");
    let mut e = Enum {
        values: BTreeMap::new(),
        reserved_numbers: BTreeSet::new(),
        reserved_names: vals(f, 5)
            .filter_map(|x| String::from_utf8(x.to_vec()).ok())
            .collect(),
    };
    for v in nested(f, 2)? {
        let number = required_num(&v, 2, "enum value number")? as i32;
        let value_name = required_str(&v, 1, "enum value name")?;
        if e.values.insert(number, value_name).is_some() {
            return Err(Error(format!("duplicate enum number at {path}")));
        }
    }
    add_ranges(&mut e.reserved_numbers, nested(f, 4)?)?;
    s.enums.insert(path, e);
    Ok(())
}
pub fn parse_descriptor_set(bytes: &[u8]) -> Result<Schema, Error> {
    if bytes.len() > MAX_BYTES {
        return Err(Error("descriptor set exceeds 16 MiB limit".into()));
    }
    let root = wire(bytes)?;
    let mut s = Schema {
        messages: BTreeMap::new(),
        enums: BTreeMap::new(),
        services: BTreeMap::new(),
    };
    for file in nested(&root, 1)? {
        required_str(&file, 1, "file name")?;
        let pkg = strval(&file, 2);
        for m in nested(&file, 4)? {
            message(&m, &pkg, &mut s)?
        }
        for e in nested(&file, 5)? {
            enum_desc(&e, &pkg, &mut s)?
        }
        for svc in nested(&file, 6)? {
            let n = required_str(&svc, 1, "service name")?;
            let path = if pkg.is_empty() {
                n
            } else {
                format!("{pkg}.{n}")
            };
            let mut service = Service {
                methods: BTreeMap::new(),
            };
            for method in nested(&svc, 2)? {
                let name = required_str(&method, 1, "method name")?;
                let input = required_str(&method, 2, "method input type")?;
                let output = required_str(&method, 3, "method output type")?;
                service.methods.insert(
                    name,
                    (input, output, num(&method, 5) != 0, num(&method, 6) != 0),
                );
            }
            s.services.insert(path, service);
        }
    }
    Ok(s)
}
fn reserved(omitted: &BTreeSet<i32>, added: &BTreeSet<i32>) -> bool {
    omitted.iter().any(|n| !added.contains(n))
}
pub fn compare(old: &Schema, new: &Schema) -> Vec<Finding> {
    let mut out = Vec::new();
    for (name, om) in &old.messages {
        let Some(nm) = new.messages.get(name) else {
            out.push(f(
                "MESSAGE_REMOVED",
                Severity::Breaking,
                name,
                "present",
                "removed",
                "Message removed",
            ));
            continue;
        };
        for (number, of) in &om.fields {
            if let Some(nf) = nm.fields.get(number) {
                if of.kind != nf.kind {
                    out.push(f(
                        "WIRE_TYPE_CHANGED",
                        Severity::Breaking,
                        &format!("{name}.{}", of.name),
                        format!("{} (wire {})", kind(of.kind), wire_type(of.kind)),
                        format!("{} (wire {})", kind(nf.kind), wire_type(nf.kind)),
                        "Field number now has an incompatible wire type",
                    ))
                }
                if of.name != nf.name {
                    out.push(f(
                        "FIELD_RENAMED",
                        Severity::Warning,
                        &format!("{name}.{}", of.name),
                        &of.name,
                        &nf.name,
                        "Source-level field name changed",
                    ))
                }
                if of.label == 2 && nf.label != 2 {
                    out.push(f(
                        "REQUIRED_FIELD_REMOVED",
                        Severity::Breaking,
                        &format!("{name}.{}", of.name),
                        "required",
                        "not required",
                        "Removing required presence can break older readers",
                    ))
                }
                if of.type_name != nf.type_name && of.kind == 11 {
                    out.push(f(
                        "MESSAGE_TYPE_CHANGED",
                        Severity::Breaking,
                        &format!("{name}.{}", of.name),
                        &of.type_name,
                        &nf.type_name,
                        "Referenced message type changed",
                    ))
                }
            } else if let Some(nf) = nm.fields.values().find(|x| x.name == of.name) {
                out.push(f(
                    "FIELD_NUMBER_CHANGED",
                    Severity::Breaking,
                    &format!("{name}.{}", of.name),
                    of.number.to_string(),
                    nf.number.to_string(),
                    "Field moved to a different wire number",
                ))
            } else {
                out.push(f(
                    "FIELD_REMOVED",
                    Severity::Warning,
                    &format!("{name}.{}", of.name),
                    of.number.to_string(),
                    "removed",
                    "Removed field; reserve its number and name",
                ));
                if nm.fields.contains_key(number) {
                    out.push(f(
                        "FIELD_NUMBER_REUSED",
                        Severity::Breaking,
                        &format!("{name}#{number}"),
                        of.name.clone(),
                        nm.fields[number].name.clone(),
                        "A removed field number was reused",
                    ))
                } else if !nm.reserved_numbers.contains(number) {
                    out.push(f(
                        "RESERVATION_REMOVED",
                        Severity::Warning,
                        &format!("{name}#{number}"),
                        "field in baseline",
                        "number not reserved",
                        "Reserve removed field numbers to prevent future reuse",
                    ))
                }
                if !nm.reserved_names.contains(&of.name) {
                    out.push(f(
                        "RESERVED_NAME_MISSING",
                        Severity::Warning,
                        &format!("{name}.{}", of.name),
                        of.name.clone(),
                        "name not reserved",
                        "Reserve removed field names to prevent accidental reuse",
                    ));
                }
            }
        }
        for (n, nf) in &nm.fields {
            if !om.fields.contains_key(n) && !om.reserved_numbers.contains(n) {
                out.push(f(
                    "FIELD_NUMBER_REUSED",
                    Severity::Breaking,
                    &format!("{name}#{}", n),
                    "reserved or unused",
                    nf.name.clone(),
                    "Candidate assigns a number reserved in the baseline",
                ))
            }
            if nf.label == 2 && !om.fields.contains_key(n) {
                out.push(f(
                    "REQUIRED_FIELD_ADDED",
                    Severity::Breaking,
                    &format!("{name}.{}", nf.name),
                    "absent",
                    "required",
                    "New required fields make old writers unable to satisfy the schema",
                ))
            }
        }
        if reserved(&om.reserved_numbers, &nm.reserved_numbers) {
            out.push(f(
                "RESERVATION_REMOVED",
                Severity::Warning,
                name,
                "reserved number",
                "reservation removed",
                "Removed numeric reservations can permit unsafe future reuse",
            ))
        }
        for r in &om.reserved_names {
            if !nm.reserved_names.contains(r) {
                out.push(f(
                    "RESERVED_NAME_REMOVED",
                    Severity::Warning,
                    name,
                    r,
                    "reservation removed",
                    "Removed name reservations can permit unsafe future reuse",
                ))
            }
        }
    }
    for (name, oe) in &old.enums {
        if let Some(ne) = new.enums.get(name) {
            for (n, v) in &oe.values {
                match ne.values.get(n) {
                    Some(nv) if nv != v => out.push(f(
                        "ENUM_VALUE_RENAMED",
                        Severity::Warning,
                        &format!("{name}.{v}"),
                        v,
                        nv,
                        "Enum value name changed",
                    )),
                    None => {
                        out.push(f(
                            "ENUM_NUMBER_REMOVED",
                            Severity::Breaking,
                            &format!("{name}.{v}"),
                            n.to_string(),
                            "removed",
                            "Enum numeric value removed",
                        ));
                        if ne.values.values().any(|x| x == v) {
                            out.push(f(
                                "ENUM_NUMBER_CHANGED",
                                Severity::Breaking,
                                &format!("{name}.{v}"),
                                n.to_string(),
                                ne.values
                                    .iter()
                                    .find(|(_, x)| *x == v)
                                    .unwrap()
                                    .0
                                    .to_string(),
                                "Enum value number changed",
                            ))
                        }
                    }
                    _ => {}
                }
            }
            if reserved(&oe.reserved_numbers, &ne.reserved_numbers) {
                out.push(f(
                    "RESERVATION_REMOVED",
                    Severity::Warning,
                    name,
                    "reserved enum number",
                    "reservation removed",
                    "Removed enum reservation",
                ))
            }
            for old_name in &oe.reserved_names {
                if !ne.reserved_names.contains(old_name) {
                    out.push(f(
                        "RESERVED_NAME_REMOVED",
                        Severity::Warning,
                        name,
                        old_name,
                        "reservation removed",
                        "Removed enum name reservations can permit unsafe future reuse",
                    ));
                }
            }
        }
    }
    for (name, os) in &old.services {
        if let Some(ns) = new.services.get(name) {
            for (m, signature) in &os.methods {
                match ns.methods.get(m) {
                    None => out.push(f(
                        "METHOD_REMOVED",
                        Severity::Breaking,
                        &format!("{name}.{m}"),
                        format!("{} -> {}", signature.0, signature.1),
                        "removed",
                        "RPC method removed",
                    )),
                    Some(nsig) if signature != nsig => out.push(f(
                        "METHOD_SIGNATURE_CHANGED",
                        Severity::Breaking,
                        &format!("{name}.{m}"),
                        format!("{} -> {}", signature.0, signature.1),
                        format!("{} -> {}", nsig.0, nsig.1),
                        "RPC method signature or streaming mode changed",
                    )),
                    _ => {}
                }
            }
        }
    }
    out.sort_by(|a, b| {
        (&a.path, &a.code, &a.before, &a.after).cmp(&(&b.path, &b.code, &b.before, &b.after))
    });
    out
}
fn f(
    code: &str,
    severity: Severity,
    path: &str,
    before: impl ToString,
    after: impl ToString,
    message: &str,
) -> Finding {
    Finding {
        code: code.into(),
        severity,
        path: path.into(),
        before: before.to_string(),
        after: after.to_string(),
        message: message.into(),
    }
}
fn kind(k: i32) -> &'static str {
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
        10 => "group",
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
fn wire_type(k: i32) -> u8 {
    match k {
        1 | 6 | 16 => 1,
        2 | 7 | 15 => 5,
        9..=12 => 2,
        3 | 4 | 5 | 8 | 13 | 14 | 17 | 18 => 0,
        _ => 255,
    }
}
