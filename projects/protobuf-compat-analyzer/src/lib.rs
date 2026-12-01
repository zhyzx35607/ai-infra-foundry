use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub file: String,
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    pub start: i32,
    pub end: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub number: i32,
    pub ty: String,
    pub cardinality: String,
    pub oneof: Option<String>,
    pub location: Location,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumValue {
    pub name: String,
    pub number: i32,
    pub location: Location,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enum {
    pub name: String,
    pub values: BTreeMap<String, EnumValue>,
    pub reserved_numbers: Vec<Range>,
    pub reserved_names: BTreeSet<String>,
    pub location: Location,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub name: String,
    pub fields: BTreeMap<i32, Field>,
    pub reserved_numbers: Vec<Range>,
    pub reserved_names: BTreeSet<String>,
    pub oneofs: BTreeSet<String>,
    pub location: Location,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema {
    pub syntax: String,
    pub package: String,
    pub messages: BTreeMap<String, Message>,
    pub enums: BTreeMap<String, Enum>,
}

#[derive(Debug, Clone)]
struct Token {
    text: String,
    line: usize,
    column: usize,
}

fn lex(source: &str) -> Result<Vec<Token>, String> {
    const MAX_TOKENS: usize = 200_000;
    let mut out = Vec::new();
    let mut chars = source.char_indices().peekable();
    let (mut line, mut col) = (1, 1);
    while let Some((_, c)) = chars.next() {
        if c.is_whitespace() {
            if c == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            continue;
        }
        if c == '/' && chars.peek().is_some_and(|(_, n)| *n == '/') {
            for (_, n) in chars.by_ref() {
                if n == '\n' {
                    line += 1;
                    col = 1;
                    break;
                }
                col += 1;
            }
            continue;
        }
        if c == '/' && chars.peek().is_some_and(|(_, n)| *n == '*') {
            chars.next();
            col += 2;
            let mut closed = false;
            while let Some((_, n)) = chars.next() {
                if n == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                if n == '*' && chars.peek().is_some_and(|(_, x)| *x == '/') {
                    chars.next();
                    col += 1;
                    closed = true;
                    break;
                }
            }
            if !closed {
                return Err(format!("{line}:{col}: unterminated block comment"));
            }
            continue;
        }
        let start_line = line;
        let start_col = col;
        if c == '"' {
            let mut value = String::new();
            let mut closed = false;
            while let Some((_, n)) = chars.next() {
                col += 1;
                if n == '"' {
                    closed = true;
                    break;
                }
                if n == '\\' {
                    if let Some((_, escaped)) = chars.next() {
                        col += 1;
                        value.push(escaped);
                    } else {
                        break;
                    }
                } else if n == '\n' {
                    return Err(format!("{start_line}:{start_col}: newline in string"));
                } else {
                    value.push(n);
                }
            }
            if !closed {
                return Err(format!("{start_line}:{start_col}: unterminated string"));
            }
            out.push(Token {
                text: format!("\"{value}\""),
                line: start_line,
                column: start_col,
            });
            if out.len() > MAX_TOKENS {
                return Err(format!("input exceeds {MAX_TOKENS} tokens"));
            }
            col += 1;
            continue;
        }
        if "{}[]=;,.<>".contains(c) {
            out.push(Token {
                text: c.to_string(),
                line,
                column: col,
            });
            if out.len() > MAX_TOKENS {
                return Err(format!("input exceeds {MAX_TOKENS} tokens"));
            }
            col += 1;
            continue;
        }
        let mut text = String::from(c);
        col += 1;
        while let Some((_, n)) = chars.peek() {
            if n.is_ascii_alphanumeric() || *n == '_' || *n == '.' {
                let n = *n;
                chars.next();
                text.push(n);
                col += 1;
            } else {
                break;
            }
        }
        out.push(Token {
            text,
            line: start_line,
            column: start_col,
        });
        if out.len() > MAX_TOKENS {
            return Err(format!("input exceeds {MAX_TOKENS} tokens"));
        }
    }
    Ok(out)
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    file: String,
    schema: Schema,
}
impl Parser {
    fn peek(&self) -> &str {
        self.tokens
            .get(self.at)
            .map_or("<eof>", |t| t.text.as_str())
    }
    fn loc(&self) -> Location {
        self.tokens.get(self.at).map_or(
            Location {
                file: self.file.clone(),
                line: 1,
                column: 1,
            },
            |t| Location {
                file: self.file.clone(),
                line: t.line,
                column: t.column,
            },
        )
    }
    fn pop(&mut self) -> Result<Token, String> {
        let t = self
            .tokens
            .get(self.at)
            .cloned()
            .ok_or_else(|| format!("{}: unexpected end of file", self.file))?;
        self.at += 1;
        Ok(t)
    }
    fn expect(&mut self, text: &str) -> Result<(), String> {
        let t = self.pop()?;
        if t.text != text {
            return Err(format!(
                "{}:{}:{}: expected '{text}', found '{}'",
                self.file, t.line, t.column, t.text
            ));
        }
        Ok(())
    }
    fn ident(&mut self) -> Result<String, String> {
        let t = self.pop()?;
        if t.text
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        {
            Ok(t.text)
        } else {
            Err(format!(
                "{}:{}:{}: expected identifier",
                self.file, t.line, t.column
            ))
        }
    }
    fn number(&mut self) -> Result<i32, String> {
        let t = self.pop()?;
        t.text.parse().map_err(|_| {
            format!(
                "{}:{}:{}: expected 32-bit integer",
                self.file, t.line, t.column
            )
        })
    }
    fn qualified(&mut self) -> Result<String, String> {
        let mut s = self.ident()?;
        while self.peek() == "." {
            self.pop()?;
            s.push('.');
            s.push_str(&self.ident()?);
        }
        Ok(s)
    }
    fn parse(mut self) -> Result<Schema, String> {
        while self.peek() != "<eof>" {
            match self.peek() {
                "syntax" => {
                    self.pop()?;
                    self.expect("=")?;
                    self.schema.syntax = self.pop()?.text.trim_matches('"').into();
                    self.expect(";")?;
                }
                "package" => {
                    self.pop()?;
                    self.schema.package = self.qualified()?;
                    self.expect(";")?;
                }
                "import" => return Err("imports are outside the supported syntax subset".into()),
                "message" => self.message(self.schema.package.clone())?,
                "enum" => self.enumeration(self.schema.package.clone())?,
                "option" => while self.pop()?.text != ";" {},
                "<eof>" => break,
                other => {
                    return Err(format!(
                        "{}:{}:{}: unsupported top-level declaration '{other}'",
                        self.loc().file,
                        self.loc().line,
                        self.loc().column
                    ))
                }
            }
        }
        if self.schema.syntax != "proto2" && self.schema.syntax != "proto3" {
            return Err("syntax must declare proto2 or proto3".into());
        }
        Ok(self.schema)
    }
    fn message(&mut self, prefix: String) -> Result<(), String> {
        self.pop()?;
        let name = self.ident()?;
        let full = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        let loc = self.loc();
        self.expect("{")?;
        let mut msg = Message {
            name: full.clone(),
            fields: BTreeMap::new(),
            reserved_numbers: Vec::new(),
            reserved_names: BTreeSet::new(),
            oneofs: BTreeSet::new(),
            location: loc,
        };
        while self.peek() != "}" {
            if self.peek() == "<eof>" {
                return Err(format!("{}: unterminated message {full}", self.file));
            }
            match self.peek() {
                "message" => self.message(full.clone())?,
                "enum" => self.enumeration(full.clone())?,
                "reserved" => {
                    self.pop()?;
                    if self.peek().starts_with('"') {
                        loop {
                            msg.reserved_names
                                .insert(self.pop()?.text.trim_matches('"').into());
                            if self.peek() != "," {
                                break;
                            }
                            self.pop()?;
                        }
                    } else {
                        msg.reserved_numbers.extend(self.ranges()?);
                    }
                    self.expect(";")?;
                }
                "oneof" => {
                    self.pop()?;
                    let oneof = self.ident()?;
                    if !msg.oneofs.insert(oneof.clone()) {
                        return Err(format!("duplicate oneof {oneof} in {full}"));
                    }
                    self.expect("{")?;
                    while self.peek() != "}" {
                        if self.peek() == "<eof>" {
                            return Err(format!("{}: unterminated oneof {oneof}", self.file));
                        }
                        if self.peek() == "option" {
                            while self.pop()?.text != ";" {}
                        } else {
                            self.field(&mut msg, Some(oneof.clone()), String::new())?;
                        }
                    }
                    self.expect("}")?;
                }
                "option" | "extensions" => while self.pop()?.text != ";" {},
                "}" => break,
                _ => self.field(&mut msg, None, String::new())?,
            }
        }
        self.expect("}")?;
        if self.schema.messages.insert(full.clone(), msg).is_some() {
            return Err(format!("duplicate message {full}"));
        }
        Ok(())
    }
    fn field(
        &mut self,
        msg: &mut Message,
        oneof: Option<String>,
        forced: String,
    ) -> Result<(), String> {
        let loc = self.loc();
        let card =
            if forced.is_empty() && ["optional", "required", "repeated"].contains(&self.peek()) {
                self.pop()?.text
            } else {
                forced
            };
        let ty = self.qualified()?;
        let name = self.ident()?;
        self.expect("=")?;
        let number = self.number()?;
        if number <= 0 || number > 536_870_911 || (19_000..=19_999).contains(&number) {
            return Err(format!(
                "{}:{}:{}: illegal protobuf field number {number}",
                self.file, loc.line, loc.column
            ));
        }
        if msg.reserved_names.contains(&name) || reserved(&msg.reserved_numbers, number) {
            return Err(format!(
                "{}:{}:{}: field conflicts with a reserved name or number",
                self.file, loc.line, loc.column
            ));
        }
        if self.peek() == "[" {
            self.pop()?;
            let mut depth = 1;
            while depth > 0 {
                let t = self.pop()?;
                if t.text == "[" {
                    depth += 1;
                }
                if t.text == "]" {
                    depth -= 1;
                }
            }
        }
        self.expect(";")?;
        if msg.fields.values().any(|f| f.name == name) || msg.fields.contains_key(&number) {
            return Err(format!(
                "{}:{}:{}: duplicate field name or number",
                self.file, loc.line, loc.column
            ));
        }
        msg.fields.insert(
            number,
            Field {
                name,
                number,
                ty,
                cardinality: if card.is_empty() {
                    "optional".into()
                } else {
                    card
                },
                oneof,
                location: loc,
            },
        );
        Ok(())
    }
    fn ranges(&mut self) -> Result<Vec<Range>, String> {
        let mut ranges = Vec::new();
        loop {
            let start = self.number()?;
            let end = if self.peek() == "to" {
                self.pop()?;
                if self.peek() == "max" {
                    self.pop()?;
                    536_870_911
                } else {
                    self.number()?
                }
            } else {
                start
            };
            if start > end {
                return Err("reserved range start exceeds end".into());
            }
            if start < 1 || end > 536_870_911 {
                return Err("reserved field range is outside protobuf field-number bounds".into());
            }
            ranges.push(Range { start, end });
            if self.peek() != "," {
                break;
            }
            self.pop()?;
        }
        Ok(ranges)
    }
    fn enumeration(&mut self, prefix: String) -> Result<(), String> {
        self.pop()?;
        let short = self.ident()?;
        let name = if prefix.is_empty() {
            short.clone()
        } else {
            format!("{prefix}.{short}")
        };
        let loc = self.loc();
        self.expect("{")?;
        let mut en = Enum {
            name: name.clone(),
            values: BTreeMap::new(),
            reserved_numbers: Vec::new(),
            reserved_names: BTreeSet::new(),
            location: loc,
        };
        while self.peek() != "}" {
            if self.peek() == "<eof>" {
                return Err(format!("{}: unterminated enum {name}", self.file));
            }
            match self.peek() {
                "reserved" => {
                    self.pop()?;
                    if self.peek().starts_with('"') {
                        loop {
                            en.reserved_names
                                .insert(self.pop()?.text.trim_matches('"').into());
                            if self.peek() != "," {
                                break;
                            }
                            self.pop()?;
                        }
                    } else {
                        en.reserved_numbers.extend(self.ranges()?);
                    }
                    self.expect(";")?;
                }
                "option" => while self.pop()?.text != ";" {},
                _ => {
                    let loc = self.loc();
                    let vname = self.ident()?;
                    self.expect("=")?;
                    let number = self.number()?;
                    if en.reserved_names.contains(&vname) || reserved(&en.reserved_numbers, number)
                    {
                        return Err(format!(
                            "{}:{}:{}: enum value conflicts with a reserved name or number",
                            self.file, loc.line, loc.column
                        ));
                    }
                    if self.peek() == "[" {
                        self.pop()?;
                        while self.pop()?.text != "]" {}
                    }
                    self.expect(";")?;
                    if en
                        .values
                        .insert(
                            vname.clone(),
                            EnumValue {
                                name: vname,
                                number,
                                location: loc,
                            },
                        )
                        .is_some()
                    {
                        return Err(format!("duplicate enum value in {name}"));
                    }
                    if en
                        .values
                        .values()
                        .filter(|value| value.number == number)
                        .count()
                        > 1
                    {
                        return Err(format!("duplicate enum number in {name}"));
                    }
                }
            }
        }
        self.expect("}")?;
        if self.schema.enums.insert(name.clone(), en).is_some() {
            return Err(format!("duplicate enum {name}"));
        }
        Ok(())
    }
}

pub fn parse(source: &str, file: &str) -> Result<Schema, String> {
    const MAX_SOURCE_BYTES: usize = 4 * 1024 * 1024;
    if source.len() > MAX_SOURCE_BYTES {
        return Err(format!("input exceeds {MAX_SOURCE_BYTES} bytes"));
    }
    let tokens = lex(source)?;
    Parser {
        tokens,
        at: 0,
        file: file.into(),
        schema: Schema {
            syntax: String::new(),
            package: String::new(),
            messages: BTreeMap::new(),
            enums: BTreeMap::new(),
        },
    }
    .parse()
}

#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub breaking_severity: SeverityLevel,
    pub required_addition_breaks: bool,
    pub enum_addition_breaks: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeverityLevel {
    Error,
    Warning,
    Info,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            breaking_severity: SeverityLevel::Error,
            required_addition_breaks: true,
            enum_addition_breaks: false,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub severity: SeverityLevel,
    pub message: String,
    pub baseline: Option<Location>,
    pub candidate: Option<Location>,
}
#[derive(Debug)]
pub struct Report {
    pub compatible: bool,
    pub diagnostics: Vec<Diagnostic>,
}
fn diag(
    ds: &mut Vec<Diagnostic>,
    code: &str,
    severity: SeverityLevel,
    message: String,
    old: Option<Location>,
    new: Option<Location>,
) {
    ds.push(Diagnostic {
        code: code.into(),
        severity,
        message,
        baseline: old,
        candidate: new,
    });
}
fn wire(ty: &str) -> Option<u8> {
    match ty {
        "double" | "fixed64" | "sfixed64" => Some(1),
        "float" | "fixed32" | "sfixed32" => Some(5),
        "string" | "bytes" => Some(2),
        "int32" | "int64" | "uint32" | "uint64" | "sint32" | "sint64" | "bool" => Some(0),
        _ if ty.starts_with('.') || ty.chars().next().is_some_and(|c| c.is_ascii_uppercase()) => {
            Some(2)
        }
        _ => None,
    }
}
fn reserved(ranges: &[Range], n: i32) -> bool {
    ranges.iter().any(|r| (r.start..=r.end).contains(&n))
}
pub fn compare(old: &Schema, new: &Schema, policy: Policy) -> Report {
    let mut ds = Vec::new();
    for (name, om) in &old.messages {
        let Some(nm) = new.messages.get(name) else {
            diag(
                &mut ds,
                "MESSAGE_REMOVED",
                policy.breaking_severity,
                format!("message {name} was removed"),
                Some(om.location.clone()),
                None,
            );
            continue;
        };
        for (number, of) in &om.fields {
            if let Some(nf) = nm.fields.get(number) {
                if of.name != nf.name {
                    diag(
                        &mut ds,
                        "FIELD_NUMBER_REUSED",
                        policy.breaking_severity,
                        format!(
                            "field number {number} changed name from '{}' to '{}'",
                            of.name, nf.name
                        ),
                        Some(of.location.clone()),
                        Some(nf.location.clone()),
                    );
                }
                if of.ty != nf.ty && (wire(&of.ty).is_none() || wire(&nf.ty).is_none()) {
                    diag(
                        &mut ds,
                        "FIELD_TYPE_UNRESOLVED",
                        policy.breaking_severity,
                        format!(
                            "field {} ({number}) has an unresolved named type change from {} to {}",
                            of.name, of.ty, nf.ty
                        ),
                        Some(of.location.clone()),
                        Some(nf.location.clone()),
                    );
                }
                if of.ty != nf.ty && wire(&of.ty) != wire(&nf.ty) {
                    diag(
                        &mut ds,
                        "FIELD_WIRE_TYPE_CHANGED",
                        policy.breaking_severity,
                        format!(
                            "field {} ({number}) changed wire type from {} to {}",
                            of.name, of.ty, nf.ty
                        ),
                        Some(of.location.clone()),
                        Some(nf.location.clone()),
                    );
                } else if of.ty != nf.ty {
                    diag(&mut ds, "FIELD_TYPE_CHANGED", SeverityLevel::Warning, format!("field {} ({number}) changed type from {} to {} within the same wire class", of.name, of.ty, nf.ty), Some(of.location.clone()), Some(nf.location.clone()));
                }
                if of.cardinality != nf.cardinality {
                    diag(
                        &mut ds,
                        "FIELD_CARDINALITY_CHANGED",
                        policy.breaking_severity,
                        format!(
                            "field {} ({number}) changed cardinality from {} to {}",
                            of.name, of.cardinality, nf.cardinality
                        ),
                        Some(of.location.clone()),
                        Some(nf.location.clone()),
                    );
                }
                if of.oneof != nf.oneof {
                    diag(
                        &mut ds,
                        "FIELD_ONEOF_CHANGED",
                        policy.breaking_severity,
                        format!("field {} ({number}) changed oneof membership", of.name),
                        Some(of.location.clone()),
                        Some(nf.location.clone()),
                    );
                }
                if of
                    .oneof
                    .as_ref()
                    .is_some_and(|name| !nm.oneofs.contains(name))
                {
                    diag(
                        &mut ds,
                        "ONEOF_REMOVED",
                        policy.breaking_severity,
                        format!(
                            "oneof {} containing field {} was removed",
                            of.oneof.as_deref().unwrap_or_default(),
                            of.name
                        ),
                        Some(of.location.clone()),
                        Some(nm.location.clone()),
                    );
                }
            } else {
                let renamed = nm.fields.values().find(|f| f.name == of.name);
                let reserved_num = reserved(&nm.reserved_numbers, *number);
                let reserved_name = nm.reserved_names.contains(&of.name);
                let (code, severity, message) = if let Some(nf) = renamed {
                    (
                        "FIELD_RENUMBERED",
                        policy.breaking_severity,
                        format!(
                            "field {} moved from number {} to {}",
                            of.name, number, nf.number
                        ),
                    )
                } else if reserved_num || reserved_name {
                    (
                        "FIELD_REMOVED_RESERVED",
                        SeverityLevel::Info,
                        format!("removed field {} ({number}) is reserved", of.name),
                    )
                } else {
                    (
                        "FIELD_REMOVED_UNRESERVED",
                        policy.breaking_severity,
                        format!(
                            "field {} ({number}) was removed without reserving its number and name",
                            of.name
                        ),
                    )
                };
                diag(
                    &mut ds,
                    code,
                    severity,
                    message,
                    Some(of.location.clone()),
                    renamed.map(|f| f.location.clone()),
                );
            }
        }
        for (number, nf) in &nm.fields {
            if !om.fields.contains_key(number) {
                if let Some(previous) = om.fields.values().find(|field| field.name == nf.name) {
                    diag(
                        &mut ds,
                        "FIELD_RENUMBERED",
                        policy.breaking_severity,
                        format!(
                            "field {} moved from number {} to {}",
                            nf.name, previous.number, number
                        ),
                        Some(previous.location.clone()),
                        Some(nf.location.clone()),
                    );
                    continue;
                }
                if reserved(&om.reserved_numbers, *number) {
                    diag(&mut ds, "RESERVED_FIELD_REUSED", policy.breaking_severity, format!("candidate field {} ({number}) reuses a baseline reserved number or name", nf.name), Some(om.location.clone()), Some(nf.location.clone()));
                    continue;
                }
                if om.reserved_names.contains(&nf.name) {
                    diag(&mut ds, "RESERVED_FIELD_REUSED", policy.breaking_severity, format!("candidate field {} ({number}) reuses a baseline reserved number or name", nf.name), Some(om.location.clone()), Some(nf.location.clone()));
                } else if nf.cardinality == "required" && policy.required_addition_breaks {
                    diag(
                        &mut ds,
                        "REQUIRED_FIELD_ADDED",
                        policy.breaking_severity,
                        format!("required field {} ({number}) was added", nf.name),
                        Some(om.location.clone()),
                        Some(nf.location.clone()),
                    );
                } else {
                    diag(
                        &mut ds,
                        "FIELD_ADDED",
                        SeverityLevel::Info,
                        format!("field {} ({number}) was added", nf.name),
                        Some(om.location.clone()),
                        Some(nf.location.clone()),
                    );
                }
            }
        }
        for (number, of) in &om.fields {
            if (reserved(&nm.reserved_numbers, *number) || nm.reserved_names.contains(&of.name))
                && nm.fields.contains_key(number)
            {
                diag(
                    &mut ds,
                    "RESERVED_FIELD_CONFLICT",
                    policy.breaking_severity,
                    format!(
                        "reserved declaration conflicts with existing field {} ({number})",
                        of.name
                    ),
                    Some(of.location.clone()),
                    Some(nm.location.clone()),
                );
            }
        }
    }
    for (name, oe) in &old.enums {
        let Some(ne) = new.enums.get(name) else {
            diag(
                &mut ds,
                "ENUM_REMOVED",
                policy.breaking_severity,
                format!("enum {name} was removed"),
                Some(oe.location.clone()),
                None,
            );
            continue;
        };
        for (vn, ov) in &oe.values {
            if let Some(nv) = ne.values.get(vn) {
                if ov.number != nv.number {
                    diag(
                        &mut ds,
                        "ENUM_VALUE_RENUMBERED",
                        policy.breaking_severity,
                        format!(
                            "enum value {name}.{vn} changed number from {} to {}",
                            ov.number, nv.number
                        ),
                        Some(ov.location.clone()),
                        Some(nv.location.clone()),
                    );
                }
            } else if reserved(&ne.reserved_numbers, ov.number) || ne.reserved_names.contains(vn) {
                diag(
                    &mut ds,
                    "ENUM_VALUE_REMOVED_RESERVED",
                    SeverityLevel::Info,
                    format!("enum value {name}.{vn} was removed and reserved"),
                    Some(ov.location.clone()),
                    Some(ne.location.clone()),
                );
            } else {
                diag(
                    &mut ds,
                    "ENUM_VALUE_REMOVED",
                    policy.breaking_severity,
                    format!("enum value {name}.{vn} was removed without reservation"),
                    Some(ov.location.clone()),
                    Some(ne.location.clone()),
                );
            }
        }
        for (vn, nv) in &ne.values {
            if !oe.values.contains_key(vn) {
                if oe.values.values().any(|v| v.number == nv.number)
                    || reserved(&oe.reserved_numbers, nv.number)
                    || oe.reserved_names.contains(vn)
                {
                    diag(
                        &mut ds,
                        "ENUM_NUMBER_REUSED",
                        policy.breaking_severity,
                        format!("enum value {name}.{vn} reuses number {}", nv.number),
                        Some(oe.location.clone()),
                        Some(nv.location.clone()),
                    );
                } else {
                    diag(
                        &mut ds,
                        "ENUM_VALUE_ADDED",
                        if policy.enum_addition_breaks {
                            policy.breaking_severity
                        } else {
                            SeverityLevel::Warning
                        },
                        format!("enum value {name}.{vn} ({}) was added", nv.number),
                        Some(oe.location.clone()),
                        Some(nv.location.clone()),
                    );
                }
            }
        }
    }
    ds.sort_by(|a, b| {
        (
            &a.code,
            &a.message,
            &a.baseline.as_ref().map(|l| (&l.file, l.line, l.column)),
            &a.candidate.as_ref().map(|l| (&l.file, l.line, l.column)),
        )
            .cmp(&(
                &b.code,
                &b.message,
                &b.baseline.as_ref().map(|l| (&l.file, l.line, l.column)),
                &b.candidate.as_ref().map(|l| (&l.file, l.line, l.column)),
            ))
    });
    let compatible = !ds.iter().any(|d| d.severity == SeverityLevel::Error);
    Report {
        compatible,
        diagnostics: ds,
    }
}
