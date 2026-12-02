use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CostTable {
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub instructions: BTreeMap<String, u64>,
}
fn default_version() -> String {
    "1".into()
}
impl Default for CostTable {
    fn default() -> Self {
        let instructions = [
            "unreachable",
            "nop",
            "block",
            "loop",
            "if",
            "else",
            "end",
            "br",
            "br_if",
            "br_table",
            "return",
            "call",
            "call_indirect",
            "drop",
            "select",
            "local.get",
            "local.set",
            "local.tee",
            "global.get",
            "global.set",
            "i32.load",
            "i64.load",
            "f32.load",
            "f64.load",
            "i32.store",
            "i64.store",
            "f32.store",
            "f64.store",
            "memory.size",
            "memory.grow",
            "i32.const",
            "i64.const",
            "f32.const",
            "f64.const",
            "i32.eqz",
            "i32.eq",
            "i32.ne",
            "i32.lt_s",
            "i32.lt_u",
            "i32.gt_s",
            "i32.gt_u",
            "i32.le_s",
            "i32.le_u",
            "i32.ge_s",
            "i32.ge_u",
            "i64.eqz",
            "i64.eq",
            "i64.ne",
            "i32.add",
            "i32.sub",
            "i32.mul",
            "i32.div_s",
            "i32.div_u",
            "i32.and",
            "i32.or",
            "i32.xor",
            "i32.shl",
            "i32.shr_s",
            "i32.shr_u",
            "i64.add",
            "i64.sub",
            "i64.mul",
            "f32.add",
            "f32.sub",
            "f32.mul",
            "f64.add",
            "f64.sub",
            "f64.mul",
        ]
        .into_iter()
        .map(|op| (op.to_string(), 1))
        .collect();
        Self {
            version: default_version(),
            instructions,
        }
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct FunctionReport {
    pub index: u32,
    pub name: String,
    pub imported: bool,
    pub locals: u32,
    pub instruction_count: u64,
    pub direct_fuel: u64,
    pub reachable_fuel: u64,
    pub calls: Vec<u32>,
    pub recursive: bool,
    pub unsupported_opcodes: Vec<String>,
    pub opcode_counts: BTreeMap<String, u64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub cost_table_version: String,
    pub module_bytes: usize,
    pub function_count: usize,
    pub imported_function_count: usize,
    pub functions: Vec<FunctionReport>,
}
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_module_bytes: usize,
    pub max_functions: u32,
    pub max_body_bytes: usize,
    pub max_locals: u32,
    pub max_instructions: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_module_bytes: 16 * 1024 * 1024,
            max_functions: 100_000,
            max_body_bytes: 1024 * 1024,
            max_locals: 100_000,
            max_instructions: 10_000_000,
        }
    }
}
#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Invalid(String),
    Limit(&'static str),
    Overflow,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Invalid(e) => write!(f, "invalid WebAssembly module: {e}"),
            Self::Limit(e) => write!(f, "module {e} limit exceeded"),
            Self::Overflow => write!(f, "fuel arithmetic overflow"),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, Error> {
        let b = *self
            .bytes
            .get(self.pos)
            .ok_or_else(|| Error::Invalid("unexpected end of input".into()))?;
        self.pos += 1;
        Ok(b)
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.pos.checked_add(n).ok_or(Error::Overflow)?;
        let b = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| Error::Invalid("section exceeds input".into()))?;
        self.pos = end;
        Ok(b)
    }
    fn u32(&mut self) -> Result<u32, Error> {
        let mut v = 0u32;
        for shift in (0..35).step_by(7) {
            let b = self.byte()?;
            if shift == 28 && b & 0xf0 != 0 {
                return Err(Error::Invalid("u32 LEB128 overflow".into()));
            }
            v |= ((b & 0x7f) as u32) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(Error::Invalid("invalid u32 LEB128".into()))
    }
    fn name(&mut self) -> Result<String, Error> {
        let n = self.u32()? as usize;
        let b = self.take(n)?;
        String::from_utf8(b.to_vec()).map_err(|_| Error::Invalid("name is not UTF-8".into()))
    }
    fn done(&self) -> bool {
        self.pos == self.bytes.len()
    }
}
#[derive(Default)]
struct Func {
    name: String,
    imported: bool,
    locals: u32,
    counts: BTreeMap<String, u64>,
    calls: BTreeSet<u32>,
    unsupported: BTreeSet<String>,
    fuel: u64,
}
fn signed_leb(r: &mut Reader<'_>, max: usize) -> Result<(), Error> {
    for _ in 0..max {
        if r.byte()? & 0x80 == 0 {
            return Ok(());
        }
    }
    Err(Error::Invalid("invalid signed LEB128".into()))
}
fn block_type(r: &mut Reader<'_>) -> Result<(), Error> {
    let b = r.byte()?;
    if b == 0x40 || (0x6a..=0x7f).contains(&b) {
        Ok(())
    } else {
        let mut rest = Reader {
            bytes: r.bytes,
            pos: r.pos - 1,
        };
        signed_leb(&mut rest, 5)?;
        r.pos = rest.pos;
        Ok(())
    }
}
fn opname(op: u8) -> Option<&'static str> {
    Some(match op {
        0x00 => "unreachable",
        0x01 => "nop",
        0x02 => "block",
        0x03 => "loop",
        0x04 => "if",
        0x05 => "else",
        0x0b => "end",
        0x0c => "br",
        0x0d => "br_if",
        0x0e => "br_table",
        0x0f => "return",
        0x10 => "call",
        0x11 => "call_indirect",
        0x1a => "drop",
        0x1b => "select",
        0x20 => "local.get",
        0x21 => "local.set",
        0x22 => "local.tee",
        0x23 => "global.get",
        0x24 => "global.set",
        0x28 => "i32.load",
        0x29 => "i64.load",
        0x2a => "f32.load",
        0x2b => "f64.load",
        0x36 => "i32.store",
        0x37 => "i64.store",
        0x38 => "f32.store",
        0x39 => "f64.store",
        0x3f => "memory.size",
        0x40 => "memory.grow",
        0x41 => "i32.const",
        0x42 => "i64.const",
        0x43 => "f32.const",
        0x44 => "f64.const",
        0x45 => "i32.eqz",
        0x46 => "i32.eq",
        0x47 => "i32.ne",
        0x48 => "i32.lt_s",
        0x49 => "i32.lt_u",
        0x4a => "i32.gt_s",
        0x4b => "i32.gt_u",
        0x4c => "i32.le_s",
        0x4d => "i32.le_u",
        0x4e => "i32.ge_s",
        0x4f => "i32.ge_u",
        0x50 => "i64.eqz",
        0x51 => "i64.eq",
        0x52 => "i64.ne",
        0x6a => "i32.add",
        0x6b => "i32.sub",
        0x6c => "i32.mul",
        0x6d => "i32.div_s",
        0x6e => "i32.div_u",
        0x71 => "i32.and",
        0x72 => "i32.or",
        0x73 => "i32.xor",
        0x74 => "i32.shl",
        0x75 => "i32.shr_s",
        0x76 => "i32.shr_u",
        0x7c => "i64.add",
        0x7d => "i64.sub",
        0x7e => "i64.mul",
        0x92 => "f32.add",
        0x93 => "f32.sub",
        0x94 => "f32.mul",
        0xa0 => "f64.add",
        0xa1 => "f64.sub",
        0xa2 => "f64.mul",
        _ => return None,
    })
}
fn parse_body(
    body: &[u8],
    f: &mut Func,
    table: &CostTable,
    limits: &Limits,
    total: &mut u64,
) -> Result<(), Error> {
    let mut r = Reader {
        bytes: body,
        pos: 0,
    };
    let groups = r.u32()?;
    for _ in 0..groups {
        r.u32()?;
        r.byte()?;
        f.locals = f.locals.checked_add(1).ok_or(Error::Overflow)?;
        if f.locals > limits.max_locals {
            return Err(Error::Limit("local"));
        }
    }
    let mut depth = 1u32;
    while !r.done() {
        *total += 1;
        if *total > limits.max_instructions {
            return Err(Error::Limit("instruction"));
        }
        let op = r.byte()?;
        let name = opname(op)
            .map(str::to_string)
            .unwrap_or_else(|| format!("0x{op:02x}"));
        *f.counts.entry(name.clone()).or_default() += 1;
        if let Some(cost) = table.instructions.get(&name) {
            f.fuel = f.fuel.checked_add(*cost).ok_or(Error::Overflow)?;
        } else {
            f.unsupported.insert(name.clone());
        }
        match op {
            0x02..=0x04 => {
                block_type(&mut r)?;
                depth += 1;
            }
            0x05 => {}
            0x0b => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    if !r.done() {
                        return Err(Error::Invalid("trailing bytes after function end".into()));
                    }
                    break;
                }
            }
            0x0c | 0x0d => {
                r.u32()?;
            }
            0x0e => {
                let n = r.u32()?;
                for _ in 0..=n {
                    r.u32()?;
                }
            }
            0x10 => {
                let idx = r.u32()?;
                f.calls.insert(idx);
            }
            0x11 => {
                r.u32()?;
                r.u32()?;
            }
            0x20..=0x24 => {
                r.u32()?;
            }
            0x28..=0x3e => {
                r.u32()?;
                r.u32()?;
            }
            0x3f | 0x40 => {
                r.byte()?;
            }
            0x41 => signed_leb(&mut r, 5)?,
            0x42 => signed_leb(&mut r, 10)?,
            0x43 => {
                r.take(4)?;
            }
            0x44 => {
                r.take(8)?;
            }
            0xfc => {
                let sub = r.u32()?;
                match sub {
                    0..=7 => {}
                    8 => {
                        r.u32()?;
                        r.byte()?;
                    }
                    9 => {
                        r.u32()?;
                    }
                    10 => {
                        r.byte()?;
                        r.byte()?;
                    }
                    11 => {
                        r.byte()?;
                    }
                    12 => {
                        r.u32()?;
                        r.u32()?;
                    }
                    13 => {
                        r.u32()?;
                    }
                    14 => {
                        r.u32()?;
                        r.u32()?;
                    }
                    15..=17 => {
                        r.u32()?;
                    }
                    _ => {
                        f.unsupported.insert(format!("0xfc.{sub}"));
                    }
                }
            }
            _ => {
                if op < 0x45 || (0x46..=0xc4).contains(&op) || (0xd0..=0xd2).contains(&op) {
                } else {
                    f.unsupported.insert(name);
                }
            }
        };
    }
    if depth != 0 {
        return Err(Error::Invalid("function body missing end".into()));
    }
    Ok(())
}
pub fn profile_bytes(bytes: &[u8], table: &CostTable, limits: &Limits) -> Result<Report, Error> {
    if bytes.len() > limits.max_module_bytes {
        return Err(Error::Limit("byte"));
    }
    if bytes.get(..8) != Some(b"\0asm\x01\0\0\0") {
        return Err(Error::Invalid("bad magic or version".into()));
    }
    let mut module = Reader { bytes, pos: 8 };
    let mut funcs = Vec::<Func>::new();
    let (mut defined_bodies, mut code_count) = (Vec::new(), None);
    let mut names = BTreeMap::new();
    while !module.done() {
        let id = module.byte()?;
        let len = module.u32()? as usize;
        let payload = module.take(len)?;
        let mut s = Reader {
            bytes: payload,
            pos: 0,
        };
        match id {
            0 => {}
            1 => {
                s.pos = s.bytes.len();
            }
            2 => {
                let n = s.u32()?;
                for _ in 0..n {
                    let module_name = s.name()?;
                    let field = s.name()?;
                    let kind = s.byte()?;
                    match kind {
                        0 => {
                            let typeidx = s.u32()?;
                            let _ = typeidx;
                            funcs.push(Func {
                                name: format!("import:{}:{}", module_name, field),
                                imported: true,
                                ..Func::default()
                            });
                        }
                        1 => {
                            s.byte()?;
                            let flags = s.u32()?;
                            s.u32()?;
                            if flags & 1 != 0 {
                                s.u32()?;
                            }
                        }
                        2 => {
                            let flags = s.u32()?;
                            s.u32()?;
                            if flags & 1 != 0 {
                                s.u32()?;
                            }
                        }
                        3 => {
                            s.byte()?;
                            s.byte()?;
                        }
                        _ => return Err(Error::Invalid("unknown import kind".into())),
                    }
                }
            }
            3 => {
                let n = s.u32()?;
                if n > limits.max_functions {
                    return Err(Error::Limit("function"));
                }
                for _ in 0..n {
                    s.u32()?;
                    funcs.push(Func::default());
                }
            }
            7 => {
                let n = s.u32()?;
                for _ in 0..n {
                    let name = s.name()?;
                    let kind = s.byte()?;
                    let idx = s.u32()?;
                    if kind == 0 {
                        names.insert(idx, name);
                    }
                }
            }
            10 => {
                let n = s.u32()?;
                code_count = Some(n);
                for _ in 0..n {
                    let size = s.u32()? as usize;
                    if size > limits.max_body_bytes {
                        return Err(Error::Limit("body byte"));
                    }
                    defined_bodies.push(s.take(size)?.to_vec());
                }
            }
            _ => {
                s.pos = s.bytes.len();
            }
        }
        if !s.done() {
            return Err(Error::Invalid(
                "malformed or unsupported section payload".into(),
            ));
        }
    }
    if code_count.unwrap_or(0) as usize != defined_bodies.len() {
        return Err(Error::Invalid(
            "function and code section count mismatch".into(),
        ));
    }
    if funcs.len() > limits.max_functions as usize {
        return Err(Error::Limit("function"));
    }
    let imports = funcs.iter().filter(|f| f.imported).count();
    let mut total = 0;
    for (i, body) in defined_bodies.iter().enumerate() {
        let index = imports + i;
        parse_body(body, &mut funcs[index], table, limits, &mut total)?;
    }
    for (i, f) in funcs.iter_mut().enumerate() {
        if let Some(n) = names.get(&(i as u32)) {
            f.name = n.clone()
        } else if f.name.is_empty() {
            f.name = format!("func[{i}]")
        }
    }
    for f in &funcs {
        for target in &f.calls {
            if *target as usize >= funcs.len() {
                return Err(Error::Invalid(format!("call target {target} out of range")));
            }
        }
    }
    let recursive = recursion_flags(&funcs);
    let reachable = funcs
        .iter()
        .enumerate()
        .map(|(i, _)| reachable_cost(i, &funcs, &mut BTreeSet::new()))
        .collect::<Result<Vec<_>, _>>()?;
    let functions = funcs
        .into_iter()
        .enumerate()
        .map(|(i, f)| FunctionReport {
            index: i as u32,
            name: f.name,
            imported: f.imported,
            locals: f.locals,
            instruction_count: f.counts.values().sum(),
            direct_fuel: f.fuel,
            reachable_fuel: reachable[i],
            calls: f.calls.into_iter().collect(),
            recursive: recursive[i],
            unsupported_opcodes: f.unsupported.into_iter().collect(),
            opcode_counts: f.counts,
        })
        .collect::<Vec<_>>();
    Ok(Report {
        schema_version: 1,
        cost_table_version: table.version.clone(),
        module_bytes: bytes.len(),
        function_count: functions.len(),
        imported_function_count: imports,
        functions,
    })
}
fn reachable_cost(i: usize, fs: &[Func], seen: &mut BTreeSet<usize>) -> Result<u64, Error> {
    if !seen.insert(i) {
        return Ok(0);
    }
    let mut total = fs[i].fuel;
    for target in &fs[i].calls {
        total = total
            .checked_add(reachable_cost(*target as usize, fs, seen)?)
            .ok_or(Error::Overflow)?;
    }
    Ok(total)
}
fn recursion_flags(fs: &[Func]) -> Vec<bool> {
    fn visit(i: usize, fs: &[Func], path: &mut Vec<usize>, out: &mut [bool]) {
        if let Some(pos) = path.iter().position(|x| *x == i) {
            for node in &path[pos..] {
                out[*node] = true;
            }
            return;
        }
        path.push(i);
        for target in &fs[i].calls {
            visit(*target as usize, fs, path, out)
        }
        path.pop();
    }
    let mut out = vec![false; fs.len()];
    for i in 0..fs.len() {
        visit(i, fs, &mut Vec::new(), &mut out)
    }
    out
}
pub fn profile_file(
    path: impl AsRef<Path>,
    table: &CostTable,
    limits: &Limits,
) -> Result<Report, Error> {
    let bytes = fs::read(path)?;
    profile_bytes(&bytes, table, limits)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn module(body: Vec<u8>) -> Vec<u8> {
        let mut b = b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0".to_vec();
        let mut sec = vec![1, body.len() as u8];
        sec.extend(body);
        b.push(10);
        b.push(sec.len() as u8);
        b.extend(sec);
        b
    }
    #[test]
    fn binary_cost_calls_recursion_and_bounds() {
        let bytes = module(vec![0, 0x10, 0, 0x0b]);
        let report = profile_bytes(&bytes, &CostTable::default(), &Limits::default()).unwrap();
        assert_eq!(report.functions[0].calls, vec![0]);
        assert!(report.functions[0].recursive);
        assert_eq!(report.functions[0].opcode_counts["call"], 1);
        assert!(matches!(
            profile_bytes(
                &bytes,
                &CostTable::default(),
                &Limits {
                    max_module_bytes: 8,
                    ..Limits::default()
                }
            ),
            Err(Error::Limit("byte"))
        ));
    }
    #[test]
    fn computes_known_cost_and_detects_unsupported() {
        let bytes = module(vec![0, 0x41, 7, 0x6a, 0x0b]);
        let table = CostTable {
            version: "t".into(),
            instructions: BTreeMap::from([
                ("i32.const".into(), 3),
                ("i32.add".into(), 4),
                ("end".into(), 1),
            ]),
        };
        let r = profile_bytes(&bytes, &table, &Limits::default()).unwrap();
        assert_eq!(r.functions[0].direct_fuel, 8);
        assert_eq!(r.functions[0].instruction_count, 3);
        assert!(r.functions[0].unsupported_opcodes.is_empty());
    }
}
