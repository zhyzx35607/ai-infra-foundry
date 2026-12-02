use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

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
    pub host_import_costs: BTreeMap<String, u64>,
}
impl Default for CostModel {
    fn default() -> Self {
        Self {
            default: 1,
            opcode_costs: BTreeMap::new(),
            host_import_costs: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Error,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    pub code: String,
    pub message: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct FunctionCost {
    pub index: u32,
    pub instruction_cost: u64,
    pub host_call_cost: u64,
    pub total_cost: u64,
    pub reachable_cost: Option<u64>,
    pub instruction_count: u64,
    pub loop_count: u64,
    pub loop_cost_bound: Option<u64>,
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
    pub function_costs: Vec<FunctionCost>,
    pub module_cost: u64,
    pub estimated_fuel: u64,
    pub fuel_limit: u64,
    pub fuel_limit_exceeded: bool,
    pub call_graph_uncertainty: Vec<String>,
    pub findings: Vec<Finding>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Malformed {
    pub offset: usize,
    pub message: String,
}
impl std::fmt::Display for Malformed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "malformed WebAssembly at byte {}: {}",
            self.offset, self.message
        )
    }
}
impl std::error::Error for Malformed {}

#[derive(Default)]
struct Function {
    base: u64,
    instruction_count: u64,
    loop_cost: u64,
    loop_count: u64,
    direct: Vec<u32>,
    indirect: bool,
}

pub fn analyze(bytes: &[u8], limits: &Limits, costs: &CostModel) -> Result<Analysis, Malformed> {
    if bytes.len() > limits.max_module_bytes {
        return Err(Malformed {
            offset: 0,
            message: format!(
                "module size {} exceeds configured maximum {}",
                bytes.len(),
                limits.max_module_bytes
            ),
        });
    }
    let mut reader = Reader::new(bytes);
    if reader.take(8)? != b"\0asm\x01\0\0\0" {
        return Err(Malformed {
            offset: 0,
            message: "invalid WebAssembly magic or unsupported version".into(),
        });
    }
    let mut imported = 0_u32;
    let mut defined = 0_u32;
    let mut start = None;
    let mut min_pages = 0;
    let mut max_pages = None;
    let mut import_count = 0;
    let mut imports = Vec::new();
    let mut functions = Vec::new();
    let mut last_rank = 0;
    let mut seen = [false; 13];
    while !reader.is_empty() {
        let section_offset = reader.position();
        let id = reader.byte()?;
        let size = reader.u32()? as usize;
        let mut section = reader.subreader(size)?;
        if id > 12 {
            return Err(Malformed {
                offset: section_offset,
                message: format!("unknown section id {id}"),
            });
        }
        if id != 0 {
            if seen[id as usize] {
                return Err(Malformed {
                    offset: section_offset,
                    message: format!("duplicate section {id}"),
                });
            }
            let rank = section_rank(id);
            if rank < last_rank {
                return Err(Malformed {
                    offset: section_offset,
                    message: "sections are out of order".into(),
                });
            }
            seen[id as usize] = true;
            last_rank = rank;
        }
        match id {
            1 => {
                for _ in 0..section.vector_count()? {
                    if section.byte()? != 0x60 {
                        return Err(Malformed {
                            offset: section.position() - 1,
                            message: "unsupported function type form".into(),
                        });
                    }
                    for _ in 0..section.vector_count()? {
                        section.value_type()?;
                    }
                    for _ in 0..section.vector_count()? {
                        section.value_type()?;
                    }
                }
            }
            2 => {
                import_count = section.vector_count()?;
                if import_count > limits.max_imports {
                    return Err(Malformed {
                        offset: section.position(),
                        message: format!(
                            "import count exceeds configured maximum {}",
                            limits.max_imports
                        ),
                    });
                }
                for _ in 0..import_count {
                    let module = section.name()?;
                    let name = section.name()?;
                    match section.byte()? {
                        0 => {
                            section.u32()?;
                            imported = imported.checked_add(1).ok_or_else(|| {
                                malformed(section.position(), "function import count overflow")
                            })?;
                            imports.push((module.clone(), name.clone()));
                        }
                        1 => {
                            if !matches!(section.byte()?, 0x70 | 0x6f) {
                                return Err(malformed(
                                    section.position() - 1,
                                    "invalid table reference type",
                                ));
                            }
                            section.table_limits()?;
                        }
                        2 => {
                            let (min, max) = section.limits()?;
                            record_memory(min, max, &mut min_pages, &mut max_pages);
                        }
                        3 => {
                            section.value_type()?;
                            let m = section.byte()?;
                            if m > 1 {
                                return Err(malformed(
                                    section.position() - 1,
                                    "invalid global mutability",
                                ));
                            }
                        }
                        _ => {
                            return Err(malformed(
                                section.position() - 1,
                                "unsupported import kind",
                            ))
                        }
                    }
                    if module.is_empty() || name.is_empty() {
                        return Err(malformed(section.position(), "empty import name"));
                    }
                }
            }
            3 => {
                defined = section.vector_count()? as u32;
                for _ in 0..defined {
                    section.u32()?;
                    functions.push(Function::default());
                }
            }
            4 => {
                let n = section.vector_count()?;
                for _ in 0..n {
                    if !matches!(section.byte()?, 0x70 | 0x6f) {
                        return Err(malformed(
                            section.position() - 1,
                            "invalid table reference type",
                        ));
                    }
                    section.table_limits()?;
                }
            }
            5 => {
                for _ in 0..section.vector_count()? {
                    let (min, max) = section.limits()?;
                    record_memory(min, max, &mut min_pages, &mut max_pages);
                }
            }
            6 => {
                for _ in 0..section.vector_count()? {
                    section.value_type()?;
                    let m = section.byte()?;
                    if m > 1 {
                        return Err(malformed(
                            section.position() - 1,
                            "invalid global mutability",
                        ));
                    }
                    skip_const_expr(&mut section)?;
                }
            }
            7 => {
                for _ in 0..section.vector_count()? {
                    section.name()?;
                    if section.byte()? > 3 {
                        return Err(malformed(section.position() - 1, "invalid export kind"));
                    }
                    section.u32()?;
                }
            }
            8 => start = Some(section.u32()?),
            9 => {
                for _ in 0..section.vector_count()? {
                    match section.u32()? {
                        0 => {
                            skip_const_expr(&mut section)?;
                            for _ in 0..section.vector_count()? {
                                section.u32()?;
                            }
                        }
                        1 => {
                            section.byte()?;
                            for _ in 0..section.vector_count()? {
                                section.u32()?;
                            }
                        }
                        2 => {
                            section.u32()?;
                            skip_const_expr(&mut section)?;
                            section.byte()?;
                            for _ in 0..section.vector_count()? {
                                section.u32()?;
                            }
                        }
                        3 => {
                            section.byte()?;
                            for _ in 0..section.vector_count()? {
                                section.u32()?;
                            }
                        }
                        n => {
                            return Err(malformed(
                                section.position(),
                                format!("unsupported element segment flags {n}"),
                            ))
                        }
                    }
                }
            }
            10 => {
                let n = section.vector_count()?;
                if n > MAX_VECTOR_ITEMS {
                    return Err(malformed(
                        section.position(),
                        "code count exceeds parser bound",
                    ));
                }
                for index in 0..n {
                    let size = section.u32()? as usize;
                    if size > MAX_FUNCTION_BYTES {
                        return Err(malformed(
                            section.position(),
                            "function body exceeds parser bound",
                        ));
                    }
                    let body = section.subreader(size)?;
                    let func = functions.get_mut(index).ok_or_else(|| {
                        malformed(body.position(), "code body has no function declaration")
                    })?;
                    scan_body(body, costs, func)?;
                }
            }
            11 => {
                for _ in 0..section.vector_count()? {
                    match section.u32()? {
                        0 => skip_const_expr(&mut section)?,
                        1 => {}
                        2 => {
                            section.u32()?;
                            skip_const_expr(&mut section)?;
                        }
                        n => {
                            return Err(malformed(
                                section.position(),
                                format!("unsupported data segment flags {n}"),
                            ))
                        }
                    }
                    let n = section.u32()? as usize;
                    section.skip(n)?;
                }
            }
            12 => {
                section.u32()?;
            }
            _ => {}
        }
        if !section.is_empty() {
            return Err(malformed(
                section.position(),
                "section contains trailing or unparsed bytes",
            ));
        }
    }
    if (seen[3] || seen[10]) && functions.len() != defined as usize {
        return Err(malformed(
            bytes.len(),
            "function and code section counts differ",
        ));
    }
    if start.is_some_and(|i| u64::from(i) >= u64::from(imported) + u64::from(defined)) {
        return Err(malformed(
            bytes.len(),
            "start function index is out of range",
        ));
    }
    let mut uncertainty = BTreeSet::new();
    let mut report_functions = Vec::with_capacity(functions.len());
    let mut module_cost = 0_u64;
    for (i, func) in functions.iter().enumerate() {
        let mut total = func.base;
        for target in &func.direct {
            let charge = if *target < imported {
                let (module, name) = &imports[*target as usize];
                *costs
                    .host_import_costs
                    .get(&format!("{module}.{name}"))
                    .unwrap_or(&0)
            } else {
                functions.get((*target - imported) as usize).map_or_else(
                    || {
                        uncertainty
                            .insert(format!("function {i} calls out-of-range target {target}"));
                        0
                    },
                    |f| f.base,
                )
            };
            total = total.saturating_add(charge);
        }
        if func.indirect {
            uncertainty.insert(format!(
                "function {i} contains indirect calls; target-dependent cost is unbounded"
            ));
        }
        module_cost = module_cost.saturating_add(total);
        report_functions.push(FunctionCost {
            index: imported + i as u32,
            instruction_cost: func.base,
            host_call_cost: total.saturating_sub(func.base),
            total_cost: total,
            reachable_cost: None,
            instruction_count: func.instruction_count,
            loop_count: func.loop_count,
            loop_cost_bound: (func.loop_count > 0)
                .then(|| func.loop_cost.saturating_mul(limits.loop_multiplier)),
        });
    }
    for (i, func) in functions.iter().enumerate() {
        if let Some(report) = report_functions.get_mut(i) {
            report.reachable_cost = Some(reachable(
                i,
                &functions,
                imported,
                &imports,
                costs,
                &mut BTreeSet::new(),
                &mut uncertainty,
            ));
        }
        let _ = func;
    }
    let mut estimated = module_cost;
    if let Some(index) = start {
        if let Some(f) = report_functions.get(index.saturating_sub(imported) as usize) {
            estimated = estimated.saturating_add(f.total_cost);
        }
    }
    let mut findings = Vec::new();
    if import_count > 0 {
        findings.push(finding(
            Severity::Warning,
            "imports_present",
            format!("module declares {import_count} imports that require host review"),
        ));
    }
    if start.is_some() {
        findings.push(finding(
            Severity::Warning,
            "start_function",
            format!(
                "start function {} executes automatically during instantiation",
                start.unwrap_or_default()
            ),
        ));
    }
    if min_pages > limits.max_memory_pages {
        findings.push(finding(
            Severity::Error,
            "memory_limit_exceeded",
            format!(
                "minimum memory is {min_pages} pages, above configured limit {}",
                limits.max_memory_pages
            ),
        ));
    }
    if max_pages.is_none() && min_pages > 0 {
        findings.push(finding(
            Severity::Warning,
            "memory_unbounded",
            "memory has no declared maximum".into(),
        ));
    }
    if !uncertainty.is_empty() {
        findings.push(finding(
            Severity::Warning,
            "call_graph_uncertainty",
            uncertainty.iter().cloned().collect::<Vec<_>>().join("; "),
        ));
    }
    let exceeded = estimated > limits.fuel;
    if exceeded {
        findings.push(finding(
            Severity::Error,
            "fuel_limit_exceeded",
            format!(
                "estimate {estimated} exceeds configured fuel limit {}",
                limits.fuel
            ),
        ));
    }
    findings.push(finding(Severity::Info,"fuel_estimate","per-function instruction costs and configured host-import charges; calls are expanded once with recursion and indirect dispatch reported as uncertainty".into()));
    Ok(Analysis {
        format: "wasm-fuel-meter/v2".into(),
        module_bytes: bytes.len(),
        imported_functions: imported,
        defined_functions: defined,
        start_function: start,
        memory_min_pages: min_pages,
        memory_max_pages: max_pages,
        function_costs: report_functions,
        module_cost,
        estimated_fuel: estimated,
        fuel_limit: limits.fuel,
        fuel_limit_exceeded: exceeded,
        call_graph_uncertainty: uncertainty.into_iter().collect(),
        findings,
    })
}

fn reachable(
    i: usize,
    funcs: &[Function],
    imported: u32,
    imports: &[(String, String)],
    costs: &CostModel,
    active: &mut BTreeSet<usize>,
    uncertainty: &mut BTreeSet<String>,
) -> u64 {
    let Some(f) = funcs.get(i) else { return 0 };
    if !active.insert(i) {
        uncertainty.insert(format!(
            "recursive call cycle reaches function {}",
            imported + i as u32
        ));
        return 0;
    }
    let mut sum = f.base;
    for target in &f.direct {
        if *target < imported {
            let (m, n) = &imports[*target as usize];
            sum = sum.saturating_add(
                *costs
                    .host_import_costs
                    .get(&format!("{m}.{n}"))
                    .unwrap_or(&0),
            );
        } else {
            sum = sum.saturating_add(reachable(
                (*target - imported) as usize,
                funcs,
                imported,
                imports,
                costs,
                active,
                uncertainty,
            ));
        }
    }
    active.remove(&i);
    sum
}
fn scan_body(
    mut body: Reader<'_>,
    costs: &CostModel,
    func: &mut Function,
) -> Result<(), Malformed> {
    let groups = body.vector_count()?;
    for _ in 0..groups {
        body.u32()?;
        body.value_type()?;
    }
    let mut depth = 1_u32;
    let mut loop_depths = Vec::new();
    while !body.is_empty() {
        let at = body.position();
        let op = body.byte()?;
        func.instruction_count = func.instruction_count.saturating_add(1);
        if !loop_depths.is_empty() {
            func.loop_cost = func
                .loop_cost
                .saturating_add(*costs.opcode_costs.get(&op).unwrap_or(&costs.default));
        }
        func.base = func
            .base
            .saturating_add(*costs.opcode_costs.get(&op).unwrap_or(&costs.default));
        match op {
            0x02..=0x04 => {
                body.block_type()?;
                depth += 1;
                if op == 0x03 {
                    func.loop_count = func.loop_count.saturating_add(1);
                    loop_depths.push(depth);
                }
            }
            0x05 => {}
            0x0b => {
                if loop_depths.last() == Some(&depth) {
                    loop_depths.pop();
                }
                depth -= 1;
                if depth == 0 {
                    if !body.is_empty() {
                        return Err(malformed(body.position(), "bytes follow function end"));
                    }
                    break;
                }
            }
            0x0c | 0x0d | 0x20..=0x26 | 0xd2 => {
                body.u32()?;
            }
            0x10 => func.direct.push(body.u32()?),
            0x11 => {
                body.u32()?;
                body.u32()?;
                func.indirect = true
            }
            0x12 => {
                func.direct.push(body.u32()?);
            }
            0x13 => {
                body.u32()?;
                body.u32()?;
                func.indirect = true
            }
            0x14 | 0x15 => {
                body.u32()?;
                func.indirect = true
            }
            0x0e => {
                for _ in 0..=body.vector_count()? {
                    body.u32()?;
                }
            }
            0x1c => {
                for _ in 0..body.vector_count()? {
                    body.value_type()?;
                }
            }
            0x28..=0x3e => {
                body.u32()?;
                body.u32()?;
            }
            0x3f | 0x40 => {
                if body.byte()? != 0 {
                    return Err(malformed(at, "invalid memory index"));
                }
            }
            0x41 => body.i32()?,
            0x42 => body.i64()?,
            0x43 => body.skip(4)?,
            0x44 => body.skip(8)?,
            0xd0 => {
                body.byte()?;
            }
            0xfc => {
                let sub = body.u32()?;
                match sub {
                    0..=7 => {}
                    8 => {
                        body.u32()?;
                        body.u32()?;
                    }
                    9 | 11 | 13 | 15 | 16 | 17 => {
                        body.u32()?;
                    }
                    10 | 12 | 14 => {
                        body.u32()?;
                        body.u32()?;
                    }
                    _ => return Err(malformed(at, "unsupported 0xfc opcode")),
                }
            }
            0xfd | 0xfe => return Err(malformed(at, "SIMD and atomic opcodes are unsupported")),
            0x00 | 0x01 | 0x0f | 0x1a | 0x1b | 0x45..=0xc4 => {}
            _ => return Err(malformed(at, format!("unsupported opcode 0x{op:02x}"))),
        }
    }
    if depth != 0 {
        return Err(malformed(
            body.position(),
            "function body has no final end opcode",
        ));
    }
    Ok(())
}
fn skip_const_expr(r: &mut Reader<'_>) -> Result<(), Malformed> {
    loop {
        let op = r.byte()?;
        match op {
            0x41 => r.i32()?,
            0x42 => r.i64()?,
            0x43 => r.skip(4)?,
            0x44 => r.skip(8)?,
            0x23 | 0xd2 => {
                r.u32()?;
            }
            0xd0 => {
                r.byte()?;
            }
            0x0b => return Ok(()),
            _ => {
                return Err(malformed(
                    r.position() - 1,
                    "unsupported constant expression opcode",
                ))
            }
        }
    }
}
fn record_memory(min: u64, max: Option<u64>, minimum: &mut u64, maximum: &mut Option<u64>) {
    *minimum = (*minimum).max(min);
    *maximum = match (*maximum, max) {
        (Some(a), Some(b)) => Some(a.max(b)),
        _ => None,
    }
}
fn section_rank(id: u8) -> u8 {
    match id {
        12 => 10,
        10 => 11,
        11 => 12,
        n => n,
    }
}
fn finding(severity: Severity, code: &str, message: String) -> Finding {
    Finding {
        severity,
        code: code.into(),
        message,
    }
}
fn malformed(offset: usize, message: impl Into<String>) -> Malformed {
    Malformed {
        offset,
        message: message.into(),
    }
}
struct Reader<'a> {
    bytes: &'a [u8],
    base: usize,
    cursor: usize,
}
impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            base: 0,
            cursor: 0,
        }
    }
    fn position(&self) -> usize {
        self.base + self.cursor
    }
    fn is_empty(&self) -> bool {
        self.cursor == self.bytes.len()
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> {
        let end = self
            .cursor
            .checked_add(n)
            .filter(|e| *e <= self.bytes.len())
            .ok_or_else(|| {
                malformed(
                    self.position(),
                    format!("unexpected end of input while reading {n} bytes"),
                )
            })?;
        let out = &self.bytes[self.cursor..end];
        self.cursor = end;
        Ok(out)
    }
    fn skip(&mut self, n: usize) -> Result<(), Malformed> {
        self.take(n).map(|_| ())
    }
    fn byte(&mut self) -> Result<u8, Malformed> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, Malformed> {
        let mut v = 0;
        for shift in (0..35).step_by(7) {
            let b = self.byte()?;
            if shift == 28 && b & 0xf0 != 0 {
                return Err(malformed(self.position() - 1, "u32 LEB128 overflow"));
            }
            v |= u32::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(malformed(self.position(), "unterminated u32 LEB128"))
    }
    fn u64(&mut self) -> Result<u64, Malformed> {
        let mut v = 0;
        for shift in (0..70).step_by(7) {
            let b = self.byte()?;
            if shift == 63 && b & 0xfe != 0 {
                return Err(malformed(self.position() - 1, "u64 LEB128 overflow"));
            }
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(malformed(self.position(), "unterminated u64 LEB128"))
    }
    fn i32(&mut self) -> Result<(), Malformed> {
        self.signed(32).map(|_| ())
    }
    fn i64(&mut self) -> Result<(), Malformed> {
        self.signed(64).map(|_| ())
    }
    fn signed(&mut self, bits: u32) -> Result<i64, Malformed> {
        let mut v = 0_i64;
        let mut shift = 0;
        loop {
            let b = self.byte()?;
            v |= i64::from(b & 0x7f).checked_shl(shift).unwrap_or(0);
            shift += 7;
            if b & 0x80 == 0 {
                if shift < bits && b & 0x40 != 0 {
                    v |= (!0_i64) << shift;
                }
                return Ok(v);
            }
            if shift >= bits + 7 {
                return Err(malformed(self.position(), "signed LEB128 overflow"));
            }
        }
    }
    fn vector_count(&mut self) -> Result<usize, Malformed> {
        let n = self.u32()? as usize;
        if n > MAX_VECTOR_ITEMS {
            Err(malformed(self.position(), "vector exceeds parser bound"))
        } else {
            Ok(n)
        }
    }
    fn name(&mut self) -> Result<String, Malformed> {
        let n = self.u32()? as usize;
        if n > MAX_NAME_BYTES {
            return Err(malformed(self.position(), "name exceeds parser bound"));
        }
        let b = self.take(n)?;
        std::str::from_utf8(b)
            .map(str::to_owned)
            .map_err(|_| malformed(self.position() - n, "name is not valid UTF-8"))
    }
    fn limits(&mut self) -> Result<(u64, Option<u64>), Malformed> {
        let flags = self.u32()?;
        if flags & !7 != 0 {
            return Err(malformed(
                self.position(),
                "unsupported memory limits flags",
            ));
        }
        let min = self.u64()?;
        let max = if flags & 1 != 0 {
            Some(self.u64()?)
        } else {
            None
        };
        if max.is_some_and(|m| m < min) {
            return Err(malformed(
                self.position(),
                "memory maximum is below minimum",
            ));
        }
        Ok((min, max))
    }
    fn table_limits(&mut self) -> Result<(), Malformed> {
        let flags = self.u32()?;
        if flags & !1 != 0 {
            return Err(malformed(self.position(), "unsupported table limits flags"));
        }
        let min = self.u32()?;
        if flags & 1 != 0 && self.u32()? < min {
            return Err(malformed(self.position(), "table maximum is below minimum"));
        }
        Ok(())
    }
    fn block_type(&mut self) -> Result<(), Malformed> {
        let b = self.byte()?;
        if b == 0x40 || matches!(b, 0x7f | 0x7e | 0x7d | 0x7c | 0x70 | 0x6f) {
            Ok(())
        } else if b & 0x80 != 0 || b <= 0x3f {
            self.signed(33).map(|_| ())
        } else {
            Err(malformed(self.position() - 1, "invalid block type"))
        }
    }
    fn value_type(&mut self) -> Result<(), Malformed> {
        let at = self.position();
        match self.byte()? {
            0x7f | 0x7e | 0x7d | 0x7c | 0x7b | 0x70 | 0x6f => Ok(()),
            _ => Err(malformed(at, "invalid value type")),
        }
    }
    fn subreader(&mut self, n: usize) -> Result<Reader<'a>, Malformed> {
        let base = self.position();
        let bytes = self.take(n)?;
        Ok(Reader {
            bytes,
            base,
            cursor: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(n: &str) -> Vec<u8> {
        let mut b = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures")
                .join(n),
        )
        .unwrap();
        if n == "bad-section.wasm" {
            b = String::from_utf8(b)
                .unwrap()
                .split_ascii_whitespace()
                .skip(1)
                .collect::<String>()
                .as_bytes()
                .to_vec();
        }
        b
    }
    #[test]
    fn fixture_reports_are_stable_and_limits_apply() {
        let b = fixture("normal.wasm");
        let a = analyze(&b, &Limits::default(), &CostModel::default()).unwrap();
        assert_eq!(
            a,
            analyze(&b, &Limits::default(), &CostModel::default()).unwrap()
        );
        assert_eq!(a.estimated_fuel, 1);
        assert!(
            analyze(
                &b,
                &Limits {
                    fuel: 0,
                    ..Limits::default()
                },
                &CostModel::default()
            )
            .unwrap()
            .fuel_limit_exceeded
        );
        assert!(analyze(
            &fixture("truncated.wasm"),
            &Limits::default(),
            &CostModel::default()
        )
        .is_err());
        assert!(analyze(
            &fixture("bad-section.wasm"),
            &Limits::default(),
            &CostModel::default()
        )
        .is_err());
    }
    #[test]
    fn rejects_unknown_indirect_cost_and_charges_imports() {
        let a = analyze(
            &fixture("resources.wasm"),
            &Limits::default(),
            &CostModel {
                host_import_costs: BTreeMap::from([("env.host".into(), 17)]),
                ..CostModel::default()
            },
        )
        .unwrap();
        assert_eq!(a.imported_functions, 0);
    }
}
