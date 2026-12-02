//! Conservative static reporting for the MVP WebAssembly binary format.
//!
//! Fuel counts are instruction counts for decoded function bodies. Since a
//! module does not specify loop bounds, this is a per-body cost, not a bound
//! on total runtime fuel.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionEstimate {
    pub index: u32,
    pub instruction_count: u64,
    pub contains_loop: bool,
    pub contains_memory_grow: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub functions: Vec<FunctionEstimate>,
    pub imported_functions: u32,
    pub imported_memories: u32,
    pub memory_min_pages: u64,
    pub memory_max_pages: Option<u64>,
    pub table_min_elements: u64,
    pub table_max_elements: Option<u64>,
    pub instruction_count: u64,
    pub diagnostics: Vec<String>,
}

impl Report {
    /// A finite static execution bound exists only when there are no loops.
    pub fn fuel_upper_bound(&self) -> Option<u64> {
        (!self.functions.iter().any(|f| f.contains_loop)).then_some(self.instruction_count)
    }

    /// Memory peak cannot be inferred for imported memories or memory.grow.
    pub fn memory_peak_bytes(&self) -> Option<u64> {
        if self.imported_memories > 0 || self.functions.iter().any(|f| f.contains_memory_grow) {
            None
        } else {
            self.memory_min_pages.checked_mul(65_536)
        }
    }

    pub fn to_json(&self) -> String {
        let functions = self.functions.iter().map(|f| format!(
            "{{\"index\":{},\"instruction_count\":{},\"contains_loop\":{},\"contains_memory_grow\":{}}}",
            f.index, f.instruction_count, f.contains_loop, f.contains_memory_grow
        )).collect::<Vec<_>>().join(",");
        let diagnostics = self
            .diagnostics
            .iter()
            .map(|d| format!("\"{}\"", escape_json(d)))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"functions\":[{functions}],\"imported_functions\":{},\"imported_memories\":{},\"instruction_count\":{},\"fuel_upper_bound\":{},\"memory_min_pages\":{},\"memory_max_pages\":{},\"memory_peak_bytes\":{},\"table_min_elements\":{},\"table_max_elements\":{},\"assumptions\":[\"one fuel unit per decoded opcode\",\"loop execution counts require application-supplied bounds\",\"imported resources may be changed externally\"],\"diagnostics\":[{diagnostics}]}}",
            self.imported_functions, self.imported_memories, self.instruction_count,
            option_json(self.fuel_upper_bound()), self.memory_min_pages, option_json(self.memory_max_pages),
            option_json(self.memory_peak_bytes()), self.table_min_elements, option_json(self.table_max_elements)
        )
    }
}

fn option_json(value: Option<u64>) -> String {
    value.map_or_else(|| "null".into(), |n| n.to_string())
}
fn escape_json(s: &str) -> String {
    s.chars()
        .flat_map(|c| match c {
            '"' => "\\\"".chars().collect::<Vec<_>>(),
            '\\' => "\\\\".chars().collect(),
            '\n' => "\\n".chars().collect(),
            '\r' => "\\r".chars().collect(),
            '\t' => "\\t".chars().collect(),
            c if c < ' ' => format!("\\u{:04x}", c as u32).chars().collect(),
            c => vec![c],
        })
        .collect()
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, String> {
        let b = *self.bytes.get(self.pos).ok_or("truncated input")?;
        self.pos += 1;
        Ok(b)
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).ok_or("length overflow")?;
        let b = self
            .bytes
            .get(self.pos..end)
            .ok_or("section exceeds input")?;
        self.pos = end;
        Ok(b)
    }
    fn u32(&mut self) -> Result<u32, String> {
        let mut value = 0u32;
        for i in 0..5 {
            let b = self.byte()?;
            if i == 4 && b & 0xf0 != 0 {
                return Err("u32 leb overflow".into());
            }
            value |= u32::from(b & 0x7f) << (i * 7);
            if b & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err("unterminated u32 leb".into())
    }
    fn name(&mut self) -> Result<(), String> {
        let n = usize::try_from(self.u32()?).map_err(|_| "name length overflow")?;
        std::str::from_utf8(self.take(n)?).map_err(|_| "invalid utf-8 name")?;
        Ok(())
    }
    fn done(&self) -> bool {
        self.pos == self.bytes.len()
    }
}

#[derive(Default)]
struct Limits {
    min: u64,
    max: Option<u64>,
}
fn limits(r: &mut Reader<'_>, table: bool) -> Result<Limits, String> {
    let flags = r.u32()?;
    if flags & !1 != 0 {
        return Err("unsupported limits flags".into());
    }
    let min = u64::from(r.u32()?);
    let max = if flags == 1 {
        Some(u64::from(r.u32()?))
    } else {
        None
    };
    if max.is_some_and(|m| m < min) {
        return Err("limits maximum is below minimum".into());
    }
    if !table && (min > 65_536 || max.is_some_and(|m| m > 65_536)) {
        return Err("memory limits exceed MVP maximum".into());
    }
    Ok(Limits { min, max })
}

/// Analyze a WebAssembly MVP module, rejecting malformed or unsupported bodies.
pub fn analyze(data: &[u8]) -> Result<Report, String> {
    if data.len() > 16 * 1024 * 1024 {
        return Err("module exceeds 16 MiB limit".into());
    }
    let mut module = Reader {
        bytes: data,
        pos: 0,
    };
    if module.take(8)? != b"\0asm\x01\0\0\0" {
        return Err("bad wasm magic or version".into());
    }
    let mut sections: [Option<&[u8]>; 13] = [None; 13];
    let mut last = 0;
    while !module.done() {
        let id = module.byte()?;
        if id > 12 {
            return Err("unknown section id".into());
        }
        let n = usize::try_from(module.u32()?).map_err(|_| "section length overflow")?;
        let payload = module.take(n)?;
        if id != 0 {
            if id <= last {
                return Err("duplicate or out-of-order section".into());
            }
            last = id;
            sections[id as usize] = Some(payload);
        }
    }

    let mut report = Report {
        functions: Vec::new(),
        imported_functions: 0,
        imported_memories: 0,
        memory_min_pages: 0,
        memory_max_pages: Some(0),
        table_min_elements: 0,
        table_max_elements: Some(0),
        instruction_count: 0,
        diagnostics: Vec::new(),
    };
    let mut type_count = 0;
    if let Some(payload) = sections[1] {
        let mut r = Reader {
            bytes: payload,
            pos: 0,
        };
        type_count = r.u32()?;
        for _ in 0..type_count {
            if r.byte()? != 0x60 {
                return Err("unsupported function type".into());
            }
            let params = r.u32()?;
            for _ in 0..params {
                valtype(&mut r)?;
            }
            let results = r.u32()?;
            if results > 1 {
                return Err("multi-value types are unsupported".into());
            }
            for _ in 0..results {
                valtype(&mut r)?;
            }
        }
        ensure_done(&r, 1)?;
    }
    if let Some(payload) = sections[2] {
        let mut r = Reader {
            bytes: payload,
            pos: 0,
        };
        let count = r.u32()?;
        if count > 100_000 {
            return Err("import count limit exceeded".into());
        }
        for _ in 0..count {
            r.name()?;
            r.name()?;
            match r.byte()? {
                0 => {
                    if r.u32()? >= type_count {
                        return Err("import function type index out of range".into());
                    }
                    report.imported_functions += 1;
                }
                1 => {
                    valtype(&mut r)?;
                    let l = limits(&mut r, true)?;
                    merge_limits(
                        &mut report.table_min_elements,
                        &mut report.table_max_elements,
                        &l,
                    )?;
                }
                2 => {
                    let l = limits(&mut r, false)?;
                    report.imported_memories += 1;
                    merge_limits(
                        &mut report.memory_min_pages,
                        &mut report.memory_max_pages,
                        &l,
                    )?;
                }
                3 => {
                    valtype(&mut r)?;
                    if r.byte()? > 1 {
                        return Err("invalid global mutability".into());
                    }
                }
                _ => return Err("invalid import kind".into()),
            }
        }
        ensure_done(&r, 2)?;
    }
    if let Some(payload) = sections[3] {
        let mut r = Reader {
            bytes: payload,
            pos: 0,
        };
        let count = r.u32()?;
        if count > 100_000 {
            return Err("function count limit exceeded".into());
        }
        for _ in 0..count {
            if r.u32()? >= type_count {
                return Err("function type index out of range".into());
            }
        }
        ensure_done(&r, 3)?;
    }
    for (id, is_table) in [(4u8, true), (5, false)] {
        if let Some(payload) = sections[id as usize] {
            let mut r = Reader {
                bytes: payload,
                pos: 0,
            };
            let count = r.u32()?;
            if count > 100_000 {
                return Err("resource count limit exceeded".into());
            }
            for _ in 0..count {
                if is_table {
                    valtype(&mut r)?;
                }
                let l = limits(&mut r, is_table)?;
                if is_table {
                    merge_limits(
                        &mut report.table_min_elements,
                        &mut report.table_max_elements,
                        &l,
                    )?;
                } else {
                    merge_limits(
                        &mut report.memory_min_pages,
                        &mut report.memory_max_pages,
                        &l,
                    )?;
                }
            }
            ensure_done(&r, id)?;
        }
    }
    if let Some(payload) = sections[8] {
        let mut r = Reader {
            bytes: payload,
            pos: 0,
        };
        let index = r.u32()?;
        if !r.done() || index >= report.imported_functions + section_count(sections[3])? {
            return Err("invalid start function section".into());
        }
    }
    let defined = section_count(sections[3])?;
    if let Some(payload) = sections[10] {
        let mut r = Reader {
            bytes: payload,
            pos: 0,
        };
        let count = r.u32()?;
        if count != defined {
            return Err("function/code count mismatch".into());
        }
        if count > 100_000 {
            return Err("function count limit exceeded".into());
        }
        for i in 0..count {
            let n = usize::try_from(r.u32()?).map_err(|_| "body length overflow")?;
            let body = r.take(n)?;
            let mut b = Reader {
                bytes: body,
                pos: 0,
            };
            let groups = b.u32()?;
            if groups > 100_000 {
                return Err("local group limit exceeded".into());
            }
            for _ in 0..groups {
                b.u32()?;
                valtype(&mut b)?;
            }
            let (instructions, contains_loop, contains_memory_grow) = scan(&body[b.pos..])?;
            report.instruction_count = report
                .instruction_count
                .checked_add(instructions)
                .ok_or("instruction count overflow")?;
            report.functions.push(FunctionEstimate {
                index: report.imported_functions + i,
                instruction_count: instructions,
                contains_loop,
                contains_memory_grow,
            });
        }
        ensure_done(&r, 10)?;
    } else if defined != 0 {
        return Err("function section has no code section".into());
    }
    if report.imported_memories > 0 {
        report
            .diagnostics
            .push("imported memory can change outside the module".into());
    }
    if report.functions.iter().any(|f| f.contains_loop) {
        report
            .diagnostics
            .push("loop execution requires an application-supplied bound".into());
    }
    if report.functions.iter().any(|f| f.contains_memory_grow) {
        report
            .diagnostics
            .push("memory.grow prevents a finite static peak bound".into());
    }
    Ok(report)
}

fn section_count(section: Option<&[u8]>) -> Result<u32, String> {
    if let Some(payload) = section {
        let mut r = Reader {
            bytes: payload,
            pos: 0,
        };
        r.u32()
    } else {
        Ok(0)
    }
}
fn ensure_done(r: &Reader<'_>, id: u8) -> Result<(), String> {
    if r.done() {
        Ok(())
    } else {
        Err(format!("section {id} has trailing or malformed bytes"))
    }
}
fn valtype(r: &mut Reader<'_>) -> Result<(), String> {
    if matches!(r.byte()?, 0x7f | 0x7e | 0x7d | 0x7c | 0x70) {
        Ok(())
    } else {
        Err("unsupported value type".into())
    }
}
fn merge_limits(min: &mut u64, max: &mut Option<u64>, next: &Limits) -> Result<(), String> {
    *min = min
        .checked_add(next.min)
        .ok_or("resource minimum overflow")?;
    *max = match (*max, next.max) {
        (Some(a), Some(b)) => Some(a.checked_add(b).ok_or("resource maximum overflow")?),
        _ => None,
    };
    Ok(())
}
fn signed_leb(r: &mut Reader<'_>, max: usize) -> Result<(), String> {
    for _ in 0..max {
        if r.byte()? & 0x80 == 0 {
            return Ok(());
        }
    }
    Err("unterminated signed leb".into())
}
fn block_type(r: &mut Reader<'_>) -> Result<(), String> {
    let b = r.byte()?;
    if matches!(b, 0x40 | 0x7f | 0x7e | 0x7d | 0x7c) {
        return Ok(());
    }
    if b & 0x80 == 0 {
        return Err("unsupported block type".into());
    }
    signed_leb_tail(r, b, 5)
}
fn signed_leb_tail(r: &mut Reader<'_>, mut b: u8, max: usize) -> Result<(), String> {
    for _ in 1..max {
        if b & 0x80 == 0 {
            return Ok(());
        }
        b = r.byte()?;
        if b & 0x80 == 0 {
            return Ok(());
        }
    }
    Err("unterminated signed leb".into())
}
fn scan(code: &[u8]) -> Result<(u64, bool, bool), String> {
    let mut r = Reader {
        bytes: code,
        pos: 0,
    };
    let (mut count, mut depth, mut loop_found, mut grow) = (0u64, 0usize, false, false);
    while !r.done() {
        let op = r.byte()?;
        count = count.checked_add(1).ok_or("instruction count overflow")?;
        match op {
            0x02 | 0x04 => {
                block_type(&mut r)?;
                depth += 1;
            }
            0x03 => {
                block_type(&mut r)?;
                depth += 1;
                loop_found = true;
            }
            0x05 => {
                if depth == 0 {
                    return Err("else outside if".into());
                }
            }
            0x0b => {
                if depth == 0 {
                    if r.done() {
                        break;
                    }
                    return Err("unexpected end opcode".into());
                }
                depth -= 1;
            }
            0x0c | 0x0d | 0x10 | 0x20..=0x24 | 0xd2 => {
                r.u32()?;
            }
            0x0e => {
                let n = r.u32()?;
                for _ in 0..=n {
                    r.u32()?;
                }
            }
            0x11 => {
                r.u32()?;
                if r.byte()? != 0 {
                    return Err("invalid call_indirect table index".into());
                }
            }
            0x28..=0x3e => {
                r.u32()?;
                r.u32()?;
            }
            0x3f => {
                if r.byte()? != 0 {
                    return Err("invalid memory index".into());
                }
            }
            0x40 => {
                if r.byte()? != 0 {
                    return Err("invalid memory index".into());
                }
                grow = true;
            }
            0x41 => signed_leb(&mut r, 5)?,
            0x42 => signed_leb(&mut r, 10)?,
            0x43 => {
                r.take(4)?;
            }
            0x44 => {
                r.take(8)?;
            }
            0x00..=0x01 | 0x0f | 0x1a..=0x1b | 0x45..=0xc4 => {}
            _ => return Err(format!("unsupported opcode 0x{op:02x}")),
        }
    }
    if depth != 0 {
        return Err("function body is missing end opcode".into());
    }
    Ok((count, loop_found, grow))
}
