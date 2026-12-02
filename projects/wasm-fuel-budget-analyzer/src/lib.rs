use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Policy {
    pub max_fuel: u64,
    pub max_memory_pages: u32,
    pub max_table_elements: u32,
    pub allowed_imports: Vec<String>,
    pub default_instruction_cost: u64,
    pub instruction_costs: BTreeMap<String, u64>,
    /// Loop bounds keyed by `function-index:loop-ordinal` (zero-based ordinal).
    pub loop_bounds: BTreeMap<String, u64>,
    /// Conservative fuel charged per imported function when no exact import cost is set.
    pub default_import_fuel: u64,
    pub import_fuel: BTreeMap<String, u64>,
    pub max_module_bytes: usize,
    pub max_functions: usize,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            max_fuel: 1_000_000,
            max_memory_pages: 256,
            max_table_elements: 10_000,
            allowed_imports: vec![],
            default_instruction_cost: 1,
            instruction_costs: BTreeMap::new(),
            loop_bounds: BTreeMap::new(),
            default_import_fuel: 100,
            import_fuel: BTreeMap::new(),
            max_module_bytes: 16 * 1024 * 1024,
            max_functions: 100_000,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Decision {
    pub admitted: bool,
    pub fuel_estimate: u64,
    pub functions: Vec<FunctionEstimate>,
    pub imports: Vec<String>,
    pub memory_pages: u32,
    pub table_elements: u32,
    pub memory_growth_pages_estimate: u32,
    pub assumptions: Vec<String>,
    pub uncertainty_diagnostics: Vec<String>,
    pub limit_comparisons: BTreeMap<String, LimitComparison>,
    pub diagnostics: Vec<String>,
    pub violations: Vec<String>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct LimitComparison {
    pub estimate: u64,
    pub limit: u64,
    pub within_limit: bool,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct FunctionEstimate {
    pub index: u32,
    pub instruction_count: u64,
    pub fuel: u64,
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, String> {
        let x = *self.b.get(self.p).ok_or("unexpected end of module")?;
        self.p += 1;
        Ok(x)
    }
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let e = self.p.checked_add(n).ok_or("length overflow")?;
        let x = self.b.get(self.p..e).ok_or("section exceeds module")?;
        self.p = e;
        Ok(x)
    }
    fn u32(&mut self) -> Result<u32, String> {
        let mut v = 0u32;
        for i in 0..5 {
            let b = self.byte()?;
            if i == 4 && b & 0xf0 != 0 {
                return Err("u32 leb overflow".into());
            }
            v |= ((b & 127) as u32) << (7 * i);
            if b & 128 == 0 {
                return Ok(v);
            }
        }
        Err("invalid u32 leb".into())
    }
    fn name(&mut self) -> Result<String, String> {
        let n = self.u32()? as usize;
        let s = self.bytes(n)?;
        String::from_utf8(s.to_vec()).map_err(|_| "invalid utf-8 name".into())
    }
    fn limits(&mut self) -> Result<(u32, Option<u32>), String> {
        let flags = self.u32()?;
        if flags & !1 != 0 {
            return Err("unsupported limits flags".into());
        }
        let min = self.u32()?;
        let max = if flags & 1 != 0 {
            Some(self.u32()?)
        } else {
            None
        };
        Ok((min, max))
    }
}

pub fn analyze(module: &[u8], policy: &Policy) -> Result<Decision, String> {
    if module.len() > policy.max_module_bytes {
        return Err("module exceeds byte limit".into());
    }
    if module.get(..8) != Some(b"\0asm\x01\0\0\0") {
        return Err("invalid wasm magic or version".into());
    }
    let mut r = Reader { b: module, p: 8 };
    let mut imported_funcs = 0u32;
    let mut imports = Vec::new();
    let mut mem = 0u32;
    let mut mem_max = None;
    let mut table = 0u32;
    let mut table_max = None;
    let mut bodies = Vec::new();
    let mut start = None;
    while r.p < module.len() {
        let id = r.byte()?;
        let len = r.u32()? as usize;
        let sec = r.bytes(len)?;
        let mut s = Reader { b: sec, p: 0 };
        match id {
            0 => {}
            2 => {
                let n = s.u32()?;
                for _ in 0..n {
                    let m = s.name()?;
                    let f = s.name()?;
                    let kind = s.byte()?;
                    let cap = format!("{m}.{f}");
                    match kind {
                        0 => {
                            let _ = s.u32()?;
                            imported_funcs += 1;
                            imports.push(cap)
                        }
                        1 => {
                            let _ = s.byte()?;
                            let (min, max) = s.limits()?;
                            table = table.max(min);
                            table_max = max
                        }
                        2 => {
                            let (min, max) = s.limits()?;
                            mem = mem.max(min);
                            mem_max = max
                        }
                        3 => {
                            let _ = s.byte()?;
                            let _ = s.byte()?;
                        }
                        _ => return Err("invalid import kind".into()),
                    }
                }
            }
            4 => {
                let n = s.u32()?;
                for _ in 0..n {
                    let _ = s.byte()?;
                    let (min, max) = s.limits()?;
                    table = table.max(min);
                    table_max = max;
                }
            }
            5 => {
                let n = s.u32()?;
                for _ in 0..n {
                    let (min, max) = s.limits()?;
                    mem = mem.max(min);
                    mem_max = max;
                }
            }
            8 => start = Some(s.u32()?),
            10 => {
                let n = s.u32()? as usize;
                if n > policy.max_functions {
                    return Err("function count exceeds limit".into());
                }
                for _ in 0..n {
                    let size = s.u32()? as usize;
                    bodies.push(s.bytes(size)?.to_vec());
                }
            }
            _ => {}
        }
        if s.p != sec.len() && matches!(id, 2 | 4 | 5 | 8 | 10) {
            return Err(format!("malformed section {id}"));
        }
    }
    let mut functions = Vec::new();
    let mut diagnostics = Vec::new();
    let mut uncertainty = Vec::new();
    let mut total = 0u64;
    let mut has_growth = false;
    for (i, body) in bodies.iter().enumerate() {
        let index = i as u32 + imported_funcs;
        let mut b = Reader { b: body, p: 0 };
        let groups = b.u32()?;
        for _ in 0..groups {
            let _ = b.u32()?;
            let _ = b.byte()?;
        }
        let mut costs = Vec::<(u8, u64)>::new();
        while b.p < body.len() {
            let op = b.byte()?;
            let mnemonic = opcode_name(op);
            if mnemonic.is_none() {
                diagnostics.push(format!("unknown opcode 0x{op:02x} in function {index}"));
                return Err(diagnostics.last().unwrap().clone());
            }
            match op {
                0x02..=0x04 => {
                    leb_signed(&mut b, 5)?;
                }
                0x0c | 0x0d | 0x10 | 0x20..=0x24 | 0xd2 => {
                    let _ = b.u32()?;
                }
                0x0e => {
                    let n = b.u32()?;
                    for _ in 0..=n {
                        let _ = b.u32()?;
                    }
                }
                0x11 => {
                    let _ = b.u32()?;
                    let _ = b.byte()?;
                }
                0x28..=0x3e => {
                    let _ = b.u32()?;
                    let _ = b.u32()?;
                }
                0x3f | 0x40 => {
                    let _ = b.byte()?;
                    if op == 0x40 {
                        has_growth = true
                    }
                }
                0x41 => leb_signed(&mut b, 5)?,
                0x42 => leb_signed(&mut b, 10)?,
                0x43 => {
                    let _ = b.bytes(4)?;
                }
                0x44 => {
                    let _ = b.bytes(8)?;
                }
                _ => {}
            }
            let name = mnemonic.unwrap();
            costs.push((
                op,
                policy
                    .instruction_costs
                    .get(name)
                    .copied()
                    .unwrap_or(policy.default_instruction_cost),
            ));
        }
        let mut fuel = costs
            .iter()
            .fold(0u64, |sum, (_, c)| sum.saturating_add(*c));
        let mut loop_no = 0u32;
        let mut stack = Vec::<Option<(usize, u32)>>::new();
        for pos in 0..costs.len() {
            match costs[pos].0 {
                0x02 | 0x04 => stack.push(None),
                0x03 => {
                    stack.push(Some((pos, loop_no)));
                    loop_no += 1
                }
                0x0b => {
                    if let Some(Some((begin, ordinal))) = stack.pop() {
                        let key = format!("{index}:{ordinal}");
                        if let Some(bound) = policy.loop_bounds.get(&key) {
                            if *bound > 1 {
                                let body = costs[begin + 1..pos]
                                    .iter()
                                    .fold(0u64, |s, (_, c)| s.saturating_add(*c));
                                fuel = fuel.saturating_add(body.saturating_mul(bound - 1));
                            }
                        } else {
                            fuel = fuel.max(policy.max_fuel.saturating_add(1));
                            uncertainty.push(format!("function {index} loop {ordinal} has no loop bound; finite fuel cannot be established"));
                        }
                    }
                }
                _ => {}
            }
        }
        if costs
            .iter()
            .any(|(op, _)| *op == 0x04 || *op == 0x0d || *op == 0x0e)
        {
            uncertainty.push(format!("function {index} has conditional control flow; all listed instructions are conservatively charged"));
        }
        total = total.saturating_add(fuel);
        functions.push(FunctionEstimate {
            index,
            instruction_count: costs.len() as u64,
            fuel,
        });
    }
    let mut import_fuel = 0u64;
    for import in &imports {
        let charge = policy
            .import_fuel
            .get(import)
            .copied()
            .unwrap_or(policy.default_import_fuel);
        import_fuel = import_fuel.saturating_add(charge);
        if !policy.import_fuel.contains_key(import) {
            uncertainty.push(format!(
                "import {import} uses default fuel estimate {charge}"
            ));
        }
    }
    total = total.saturating_add(import_fuel);
    if let Some(index) = start {
        if index as usize >= imported_funcs as usize + bodies.len() {
            return Err("start function index out of range".into());
        }
    }
    let growth_pages = if has_growth {
        mem_max
            .unwrap_or(policy.max_memory_pages)
            .saturating_sub(mem)
            .min(policy.max_memory_pages.saturating_sub(mem))
    } else {
        0
    };
    if has_growth {
        uncertainty.push(format!(
            "memory.grow is data-dependent; reserving up to {growth_pages} additional pages"
        ));
    }
    let effective_pages = mem.saturating_add(growth_pages);
    let effective_table = table_max.unwrap_or(table).max(table);
    let mut violations = Vec::new();
    if total > policy.max_fuel {
        violations.push("fuel budget exceeded".into())
    }
    if effective_pages > policy.max_memory_pages {
        violations.push("memory page budget exceeded".into())
    }
    if effective_table > policy.max_table_elements {
        violations.push("table element budget exceeded".into())
    }
    for i in &imports {
        if !policy.allowed_imports.contains(i) {
            violations.push(format!("import capability denied: {i}"))
        }
    }
    let comparisons = BTreeMap::from([
        ("fuel".into(), compare(total, policy.max_fuel)),
        (
            "memory_pages".into(),
            compare(effective_pages as u64, policy.max_memory_pages as u64),
        ),
        (
            "table_elements".into(),
            compare(effective_table as u64, policy.max_table_elements as u64),
        ),
    ]);
    let assumptions = vec![
        "Instruction costs are supplied by policy or use the configured default.".into(),
        "Loop annotations are maximum iteration counts keyed by function-index:loop-ordinal."
            .into(),
        "Unannotated loops cannot receive a finite fuel bound and are treated as over budget."
            .into(),
        "Imported function costs are charged once per import declaration.".into(),
        "Memory growth reserves the declared maximum or policy cap when no maximum is declared."
            .into(),
    ];
    Ok(Decision {
        admitted: violations.is_empty() && diagnostics.is_empty(),
        fuel_estimate: total,
        functions,
        imports,
        memory_pages: effective_pages,
        table_elements: effective_table,
        memory_growth_pages_estimate: growth_pages,
        assumptions,
        uncertainty_diagnostics: uncertainty,
        limit_comparisons: comparisons,
        diagnostics,
        violations,
    })
}
fn compare(estimate: u64, limit: u64) -> LimitComparison {
    LimitComparison {
        estimate,
        limit,
        within_limit: estimate <= limit,
    }
}
fn leb_signed(r: &mut Reader<'_>, max: usize) -> Result<(), String> {
    for _ in 0..max {
        if r.byte()? & 128 == 0 {
            return Ok(());
        }
    }
    Err("invalid signed leb".into())
}
fn opcode_name(op: u8) -> Option<&'static str> {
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
        0x28..=0x35 => "load",
        0x36..=0x3e => "store",
        0x3f => "memory.size",
        0x40 => "memory.grow",
        0x41 => "i32.const",
        0x42 => "i64.const",
        0x43 => "f32.const",
        0x44 => "f64.const",
        0x45..=0x4f => "i32.compare",
        0x50..=0x5a => "i64.compare",
        0x5b..=0x66 => "float.compare",
        0x67..=0x78 => "i32.numeric",
        0x79..=0x8a => "i64.numeric",
        0x8b..=0x98 => "f32.numeric",
        0x99..=0xa6 => "f64.numeric",
        0xa7..=0xbf => "convert",
        0xc0..=0xc4 => "sign_extend",
        0xd0 => "ref.null",
        0xd1 => "ref.is_null",
        0xd2 => "ref.func",
        _ => return None,
    })
}
