use serde::Serialize;
use std::collections::BTreeMap;

pub const DEFAULT_MAX_MODULE_BYTES: usize = 16 * 1024 * 1024;
const MAX_VECTOR_ITEMS: usize = 1_000_000;
const MAX_NAME_BYTES: usize = 4096;
const MAX_FUNCTION_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Limits {
    pub fuel: u64,
    pub max_module_bytes: usize,
    pub max_memory_pages: u64,
    pub max_imports: usize,
    pub loop_multiplier: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            fuel: 1_000_000,
            max_module_bytes: DEFAULT_MAX_MODULE_BYTES,
            max_memory_pages: 1024,
            max_imports: 64,
            loop_multiplier: 1000,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CostModel {
    pub default: u64,
    pub opcode_costs: BTreeMap<u8, u64>,
}

impl Default for CostModel {
    fn default() -> Self {
        Self { default: 1, opcode_costs: BTreeMap::new() }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Severity { Info, Warning, Error }

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Analysis {
    pub format: String,
    pub module_bytes: usize,
    pub imported_functions: u32,
    pub defined_functions: u32,
    pub start_function: Option<u32>,
    pub memory_min_pages: u64,
    pub memory_max_pages: Option<u64>,
    pub estimated_fuel: u64,
    pub fuel_limit: u64,
    pub fuel_limit_exceeded: bool,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Malformed { pub offset: usize, pub message: String }

impl std::fmt::Display for Malformed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "malformed WebAssembly at byte {}: {}", self.offset, self.message)
    }
}
impl std::error::Error for Malformed {}

pub fn analyze(bytes: &[u8], limits: &Limits, costs: &CostModel) -> Result<Analysis, Malformed> {
    if bytes.len() > limits.max_module_bytes {
        return Err(Malformed { offset: 0, message: format!("module size {} exceeds configured maximum {}", bytes.len(), limits.max_module_bytes) });
    }
    let mut reader = Reader::new(bytes);
    if reader.take(8)? != b"\0asm\x01\0\0\0" {
        return Err(Malformed { offset: 0, message: "invalid WebAssembly magic or unsupported version".into() });
    }
    let mut imported_functions = 0_u32;
    let mut defined_functions = 0_u32;
    let mut start_function = None;
    let mut memory_min_pages = 0_u64;
    let mut memory_max_pages = None;
    let mut import_count = 0_usize;
    let mut function_costs = Vec::new();
    let mut calls_unexpanded = false;
    let mut last_section_rank = 0_u8;
    let mut seen = [false; 13];

    while !reader.is_empty() {
        let section_offset = reader.position();
        let id = reader.byte()?;
        let size = reader.u32()? as usize;
        let payload = reader.subreader(size)?;
        if id > 12 { return Err(Malformed { offset: section_offset, message: format!("unknown section id {id}") }); }
        if id != 0 {
            if seen[id as usize] { return Err(Malformed { offset: section_offset, message: format!("duplicate section {id}") }); }
            let rank = section_rank(id);
            if rank < last_section_rank { return Err(Malformed { offset: section_offset, message: "sections are out of order".into() }); }
            seen[id as usize] = true;
            last_section_rank = rank;
        }
        let mut section = payload;
        match id {
            1 => {
                let count = section.vector_count()?;
                for _ in 0..count {
                    if section.byte()? != 0x60 { return Err(Malformed { offset: section.position() - 1, message: "unsupported function type form".into() }); }
                    let params = section.vector_count()?;
                    for _ in 0..params { section.value_type()?; }
                    let results = section.vector_count()?;
                    for _ in 0..results { section.value_type()?; }
                }
            }
            2 => {
                let count = section.vector_count()?;
                import_count = count;
                if count > limits.max_imports { return Err(Malformed { offset: section.position(), message: format!("import count exceeds configured maximum {}", limits.max_imports) }); }
                for _ in 0..count {
                    let module = section.name()?;
                    let name = section.name()?;
                    match section.byte()? {
                        0 => { section.u32()?; imported_functions = imported_functions.saturating_add(1); }
                        1 => { let reference_type = section.byte()?; if !matches!(reference_type, 0x70 | 0x6f) { return Err(Malformed { offset: section.position() - 1, message: "invalid table reference type".into() }); } section.table_limits()?; }
                        2 => { let (min, max) = section.limits()?; record_memory(min, max, &mut memory_min_pages, &mut memory_max_pages); }
                        3 => { section.byte()?; section.byte()?; }
                        4 => { section.u32()?; section.u32()?; }
                        kind => return Err(Malformed { offset: section.position() - 1, message: format!("invalid import kind {kind}") }),
                    }
                    if module.is_empty() || name.is_empty() { return Err(Malformed { offset: section.position(), message: "empty import name".into() }); }
                }
            }
            3 => {
                let count = section.vector_count()?;
                if count > MAX_VECTOR_ITEMS { return Err(Malformed { offset: section.position(), message: "function count exceeds parser bound".into() }); }
                defined_functions = count as u32;
                for _ in 0..count { section.u32()?; }
            }
            4 => {
                let count = section.vector_count()?;
                for _ in 0..count {
                    let reference_type = section.byte()?;
                    if !matches!(reference_type, 0x70 | 0x6f) { return Err(Malformed { offset: section.position() - 1, message: "invalid table reference type".into() }); }
                    section.table_limits()?;
                }
            }
            5 => {
                let count = section.vector_count()?;
                for _ in 0..count { let (min, max) = section.limits()?; record_memory(min, max, &mut memory_min_pages, &mut memory_max_pages); }
            }
            6 => {
                let count = section.vector_count()?;
                for _ in 0..count { section.value_type()?; section.byte()?; skip_const_expr(&mut section)?; }
            }
            7 => {
                let count = section.vector_count()?;
                for _ in 0..count {
                    section.name()?;
                    if section.byte()? > 3 { return Err(Malformed { offset: section.position() - 1, message: "invalid export kind".into() }); }
                    section.u32()?;
                }
            }
            8 => start_function = Some(section.u32()?),
            9 => {
                let count = section.vector_count()?;
                for _ in 0..count {
                    match section.u32()? {
                        0 => { skip_const_expr(&mut section)?; let items = section.vector_count()?; for _ in 0..items { section.u32()?; } }
                        1 => { section.byte()?; let items = section.vector_count()?; for _ in 0..items { section.u32()?; } }
                        2 => { section.u32()?; skip_const_expr(&mut section)?; section.byte()?; let items = section.vector_count()?; for _ in 0..items { section.u32()?; } }
                        3 => { section.byte()?; let items = section.vector_count()?; for _ in 0..items { section.u32()?; } }
                        flags => return Err(Malformed { offset: section.position(), message: format!("unsupported element segment flags {flags}") }),
                    }
                }
            }
            10 => {
                let count = section.vector_count()?;
                if count > MAX_VECTOR_ITEMS { return Err(Malformed { offset: section.position(), message: "code count exceeds parser bound".into() }); }
                for _ in 0..count {
                    let body_size = section.u32()? as usize;
                    if body_size > MAX_FUNCTION_BYTES { return Err(Malformed { offset: section.position(), message: "function body exceeds parser bound".into() }); }
                    let body = section.subreader(body_size)?;
                    let (cost, loops, has_calls) = scan_body(body, costs)?;
                    function_costs.push((cost, loops));
                    calls_unexpanded |= has_calls;
                }
            }
            11 => {
                let count = section.vector_count()?;
                for _ in 0..count {
                    match section.u32()? {
                        0 => { skip_const_expr(&mut section)?; }
                        1 => {}
                        2 => { section.u32()?; skip_const_expr(&mut section)?; }
                        flags => return Err(Malformed { offset: section.position(), message: format!("unsupported data segment flags {flags}") }),
                    }
                    let byte_count = section.u32()? as usize;
                    section.skip(byte_count)?;
                }
            }
            12 => { section.u32()?; }
            _ => {}
        }
        if !section.is_empty() { return Err(Malformed { offset: section.position(), message: "section contains trailing or unparsed bytes".into() }); }
    }
    if (seen[3] || seen[10]) && defined_functions as usize != function_costs.len() {
        return Err(Malformed { offset: bytes.len(), message: "function and code section counts differ".into() });
    }
    if start_function.is_some_and(|index| u64::from(index) >= u64::from(imported_functions) + u64::from(defined_functions)) {
        return Err(Malformed { offset: bytes.len(), message: "start function index is out of range".into() });
    }
    let mut findings = Vec::new();
    if import_count > 0 { findings.push(finding(Severity::Warning, "imports_present", format!("module declares {import_count} imports that require host review"))); }
    if calls_unexpanded { findings.push(finding(Severity::Warning, "calls_unexpanded", "call targets are not expanded; repeated calls and recursion may exceed the static fuel estimate".into())); }
    if let Some(index) = start_function { findings.push(finding(Severity::Warning, "start_function", format!("start function {index} executes automatically during instantiation"))); }
    let memory_bytes = memory_min_pages.saturating_mul(65_536);
    if memory_min_pages > limits.max_memory_pages { findings.push(finding(Severity::Error, "memory_limit_exceeded", format!("minimum memory is {memory_min_pages} pages, above configured limit {}", limits.max_memory_pages))); }
    else if memory_min_pages > 0 { findings.push(finding(Severity::Info, "memory_declared", format!("minimum memory is {memory_bytes} bytes ({memory_min_pages} pages)"))); }
    if memory_max_pages.is_none() && memory_min_pages > 0 { findings.push(finding(Severity::Warning, "memory_unbounded", "memory has no declared maximum".into())); }
    let function_costs: Vec<u64> = function_costs.into_iter().map(|(cost, loops)| cost.saturating_mul(limits.loop_multiplier.saturating_pow(loops.min(8) as u32))).collect();
    let mut estimated_fuel: u64 = function_costs.iter().copied().fold(0, u64::saturating_add);
    if let Some(index) = start_function {
        if let Some(cost) = index.checked_sub(imported_functions).and_then(|n| function_costs.get(n as usize)) { estimated_fuel = estimated_fuel.saturating_add(*cost); }
    }
    let exceeded = estimated_fuel > limits.fuel;
    if exceeded { findings.push(finding(Severity::Error, "fuel_limit_exceeded", format!("conservative estimate {estimated_fuel} exceeds configured fuel limit {}", limits.fuel))); }
    findings.push(finding(Severity::Info, "fuel_estimate", "static instruction-cost heuristic; loop counts use the configured multiplier and call targets are not expanded".into()));
    Ok(Analysis { format: "wasm-fuel-meter/v1".into(), module_bytes: bytes.len(), imported_functions, defined_functions, start_function, memory_min_pages, memory_max_pages, estimated_fuel, fuel_limit: limits.fuel, fuel_limit_exceeded: exceeded, findings })
}

fn record_memory(min: u64, max: Option<u64>, minimum: &mut u64, maximum: &mut Option<u64>) { *minimum = (*minimum).max(min); *maximum = match (*maximum, max) { (Some(a), Some(b)) => Some(a.max(b)), _ => None }; }
fn section_rank(id: u8) -> u8 { match id { 12 => 10, 10 => 11, 11 => 12, other => other } }
fn finding(severity: Severity, code: &str, message: String) -> Finding { Finding { severity, code: code.into(), message } }
fn skip_const_expr(reader: &mut Reader<'_>) -> Result<(), Malformed> { loop { let op = reader.byte()?; match op { 0x41 => reader.i32()?, 0x42 => reader.i64()?, 0x43 => reader.skip(4)?, 0x44 => reader.skip(8)?, 0x23 | 0xd2 => { reader.u32()?; }, 0xd0 => { reader.byte()?; }, 0x0b => return Ok(()), _ => return Err(Malformed { offset: reader.position() - 1, message: "unsupported constant expression opcode".into() }) } } }

fn scan_body(mut body: Reader<'_>, costs: &CostModel) -> Result<(u64, u8, bool), Malformed> {
    let local_groups = body.vector_count()?;
    for _ in 0..local_groups { body.u32()?; body.byte()?; }
    let mut cost = 0_u64;
    let mut loops = 0_u8;
    let mut has_calls = false;
    let mut depth = 1_u32;
    while !body.is_empty() {
        let op = body.byte()?;
        cost = cost.saturating_add(*costs.opcode_costs.get(&op).unwrap_or(&costs.default));
        match op {
            0x02..=0x04 => { body.block_type()?; if op == 0x03 { loops = loops.saturating_add(1); } depth += 1; }
            0x05 => {},
            0x0b => { depth -= 1; if depth == 0 { if !body.is_empty() { return Err(Malformed { offset: body.position(), message: "bytes follow function end".into() }); } break; } }
            0x0c | 0x0d | 0x10 | 0x12 | 0x14 | 0x15 | 0x20..=0x26 | 0xd2 => { body.u32()?; if matches!(op, 0x10 | 0x12 | 0x14 | 0x15) { has_calls = true; } }
            0x0e => { let n = body.vector_count()?; for _ in 0..=n { body.u32()?; } }
            0x11 | 0x13 => { body.u32()?; body.u32()?; has_calls = true; }
            0x1c => { let n = body.vector_count()?; for _ in 0..n { body.byte()?; } }
            0x28..=0x3e => { body.u32()?; body.u32()?; }
            0x3f | 0x40 => { body.byte()?; }
            0x41 => { body.i32()?; }
            0x42 => { body.i64()?; }
            0x43 => { body.skip(4)?; }
            0x44 => { body.skip(8)?; }
            0xd0 => { body.byte()?; }
            0xfc => { let sub = body.u32()?; match sub { 8 => { body.u32()?; body.u32()?; }, 9 | 11 | 13 | 15 | 16 | 17 => { body.u32()?; }, 10 | 12 | 14 => { body.u32()?; body.u32()?; }, _ => {} } }
            0xfd | 0xfe => { return Err(Malformed { offset: body.position() - 1, message: "SIMD and atomic opcodes are unsupported by the static scanner".into() }); }
            0x00 | 0x01 | 0x0f | 0x1a | 0x1b | 0x45..=0xc4 => {}
            _ => return Err(Malformed { offset: body.position() - 1, message: format!("unsupported opcode 0x{op:02x}") }),
        }
        if depth == 0 { break; }
    }
    if depth != 0 { return Err(Malformed { offset: body.position(), message: "function body has no final end opcode".into() }); }
    Ok((cost, loops, has_calls))
}

struct Reader<'a> { bytes: &'a [u8], base: usize, cursor: usize }
impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self { Self { bytes, base: 0, cursor: 0 } }
    fn position(&self) -> usize { self.base + self.cursor }
    fn is_empty(&self) -> bool { self.cursor == self.bytes.len() }
    fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> { let end = self.cursor.checked_add(n).filter(|e| *e <= self.bytes.len()).ok_or_else(|| Malformed { offset: self.position(), message: format!("unexpected end of input while reading {n} bytes") })?; let out = &self.bytes[self.cursor..end]; self.cursor = end; Ok(out) }
    fn skip(&mut self, n: usize) -> Result<(), Malformed> { self.take(n).map(|_| ()) }
    fn byte(&mut self) -> Result<u8, Malformed> { Ok(self.take(1)?[0]) }
    fn u32(&mut self) -> Result<u32, Malformed> { let mut value = 0_u32; for shift in (0..35).step_by(7) { let b = self.byte()?; if shift == 28 && b & 0xf0 != 0 { return Err(Malformed { offset: self.position() - 1, message: "u32 LEB128 overflow".into() }); } value |= ((b & 0x7f) as u32) << shift; if b & 0x80 == 0 { return Ok(value); } } Err(Malformed { offset: self.position(), message: "unterminated u32 LEB128".into() }) }
    fn u64(&mut self) -> Result<u64, Malformed> { let mut value = 0_u64; for shift in (0..70).step_by(7) { let b = self.byte()?; if shift == 63 && b & 0xfe != 0 { return Err(Malformed { offset: self.position() - 1, message: "u64 LEB128 overflow".into() }); } value |= ((b & 0x7f) as u64) << shift; if b & 0x80 == 0 { return Ok(value); } } Err(Malformed { offset: self.position(), message: "unterminated u64 LEB128".into() }) }
    fn i32(&mut self) -> Result<(), Malformed> { self.signed(32).map(|_| ()) }
    fn i64(&mut self) -> Result<(), Malformed> { self.signed(64).map(|_| ()) }
    fn signed(&mut self, bits: u32) -> Result<i64, Malformed> { let mut result = 0_i64; let mut shift = 0; loop { let byte = self.byte()?; result |= i64::from(byte & 0x7f).checked_shl(shift).unwrap_or(0); shift += 7; if byte & 0x80 == 0 { if shift < bits && byte & 0x40 != 0 { result |= (!0_i64) << shift; } return Ok(result); }
        if shift >= bits + 7 { return Err(Malformed { offset: self.position(), message: "signed LEB128 overflow".into() }); } } }
    fn vector_count(&mut self) -> Result<usize, Malformed> { let n = self.u32()? as usize; if n > MAX_VECTOR_ITEMS { Err(Malformed { offset: self.position(), message: "vector exceeds parser bound".into() }) } else { Ok(n) } }
    fn name(&mut self) -> Result<String, Malformed> { let n = self.u32()? as usize; if n > MAX_NAME_BYTES { return Err(Malformed { offset: self.position(), message: "name exceeds parser bound".into() }); } let bytes = self.take(n)?; std::str::from_utf8(bytes).map(str::to_owned).map_err(|_| Malformed { offset: self.position() - n, message: "name is not valid UTF-8".into() }) }
    fn limits(&mut self) -> Result<(u64, Option<u64>), Malformed> { let flags = self.u32()?; if flags & !0x7 != 0 { return Err(Malformed { offset: self.position(), message: "unsupported memory limits flags".into() }); } let min = self.u64()?; let max = if flags & 1 != 0 { Some(self.u64()?) } else { None }; if max.is_some_and(|m| m < min) { return Err(Malformed { offset: self.position(), message: "memory maximum is below minimum".into() }); } Ok((min, max)) }
    fn table_limits(&mut self) -> Result<(), Malformed> { let flags = self.u32()?; if flags & !1 != 0 { return Err(Malformed { offset: self.position(), message: "unsupported table limits flags".into() }); } let min = self.u32()?; if flags & 1 != 0 && self.u32()? < min { return Err(Malformed { offset: self.position(), message: "table maximum is below minimum".into() }); } Ok(()) }
    fn block_type(&mut self) -> Result<(), Malformed> { let b = self.byte()?; if b == 0x40 || matches!(b, 0x7f | 0x7e | 0x7d | 0x7c | 0x70 | 0x6f) { Ok(()) } else if b & 0x80 != 0 || b <= 0x3f { self.signed(33).map(|_| ()) } else { Err(Malformed { offset: self.position() - 1, message: "invalid block type".into() }) } }
    fn value_type(&mut self) -> Result<(), Malformed> { let offset = self.position(); match self.byte()? { 0x7f | 0x7e | 0x7d | 0x7c | 0x7b | 0x70 | 0x6f => Ok(()), _ => Err(Malformed { offset, message: "invalid value type".into() }) } }
    fn subreader(&mut self, size: usize) -> Result<Reader<'a>, Malformed> { let base = self.position(); let bytes = self.take(size)?; Ok(Reader { bytes, base, cursor: 0 }) }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(name: &str) -> Vec<u8> { std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(name)).unwrap() }

    #[test]
    fn scans_valid_modules_and_enforces_configured_fuel_and_memory() {
        let bytes = fixture("normal.wasm");
        let result = analyze(&bytes, &Limits::default(), &CostModel::default()).unwrap();
        assert_eq!(result.estimated_fuel, 1);
        let resources = analyze(&fixture("resources.wasm"), &Limits::default(), &CostModel::default()).unwrap();
        assert_eq!(resources.memory_min_pages, 1);
        assert!(resources.findings.iter().any(|item| item.code == "imports_present"));
        let start = analyze(&fixture("start.wasm"), &Limits::default(), &CostModel::default()).unwrap();
        assert!(start.findings.iter().any(|item| item.code == "start_function"));
        let constrained = analyze(&bytes, &Limits { fuel: 0, max_memory_pages: 0, ..Limits::default() }, &CostModel::default()).unwrap();
        assert!(constrained.fuel_limit_exceeded);
    }

    #[test]
    fn loop_estimate_and_structured_input_errors_are_deterministic() {
        let limits = Limits::default();
        let costs = CostModel::default();
        let first = analyze(&fixture("loop.wasm"), &limits, &costs).unwrap();
        let second = analyze(&fixture("loop.wasm"), &limits, &costs).unwrap();
        assert_eq!(first, second);
        assert!(first.estimated_fuel >= 1000);
        assert!(analyze(&[0, 97], &limits, &costs).unwrap_err().message.contains("unexpected end"));
        assert!(analyze(&vec![0; DEFAULT_MAX_MODULE_BYTES + 1], &limits, &costs).unwrap_err().message.contains("exceeds configured maximum"));
    }
}
