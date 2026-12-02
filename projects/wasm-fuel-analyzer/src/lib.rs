use std::fmt::Write;

pub const MODEL_VERSION: &str = "wasm-fuel-v1";

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_functions: usize,
    pub max_instructions: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 16 * 1024 * 1024,
            max_functions: 100_000,
            max_instructions: 1_000_000,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FunctionReport {
    pub index: u32,
    pub lower_fuel: Option<u64>,
    pub upper_fuel: Option<u64>,
    pub diagnostics: Vec<String>,
}

#[derive(Debug)]
pub struct Report {
    pub model_version: &'static str,
    pub assumptions: Vec<&'static str>,
    pub functions: Vec<FunctionReport>,
    pub module_lower: Option<u64>,
    pub module_upper: Option<u64>,
    pub diagnostics: Vec<String>,
}

struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, String> {
        let value = *self.bytes.get(self.position).ok_or("truncated binary")?;
        self.position += 1;
        Ok(value)
    }

    fn bytes(&mut self, length: usize) -> Result<&'a [u8], String> {
        let end = self.position.checked_add(length).ok_or("length overflow")?;
        let value = self
            .bytes
            .get(self.position..end)
            .ok_or("section exceeds input")?;
        self.position = end;
        Ok(value)
    }

    fn u32(&mut self) -> Result<u32, String> {
        let mut value = 0u32;
        for index in 0..5 {
            let byte = self.byte()?;
            if index == 4 && byte & 0xf0 != 0 {
                return Err("u32 LEB overflow".into());
            }
            value |= u32::from(byte & 0x7f) << (index * 7);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err("invalid u32 LEB".into())
    }

    fn name(&mut self) -> Result<(), String> {
        let length = self.u32()? as usize;
        let bytes = self.bytes(length)?;
        std::str::from_utf8(bytes).map_err(|_| "invalid UTF-8 name".to_string())?;
        Ok(())
    }
}

fn signed_leb(reader: &mut Reader<'_>, max_bytes: usize) -> Result<(), String> {
    for _ in 0..max_bytes {
        if reader.byte()? & 0x80 == 0 {
            return Ok(());
        }
    }
    Err("invalid signed LEB".into())
}

type Bounds = (Option<u64>, Option<u64>, Vec<String>);

fn read_limits(reader: &mut Reader<'_>) -> Result<(), String> {
    let flags = reader.u32()?;
    if flags & !1 != 0 {
        return Err("unsupported limits flags".into());
    }
    reader.u32()?;
    if flags & 1 != 0 {
        reader.u32()?;
    }
    Ok(())
}

pub fn analyze(bytes: &[u8], limits: &Limits) -> Result<Report, String> {
    if bytes.len() > limits.max_bytes {
        return Err("module byte limit exceeded".into());
    }
    if bytes.get(..8) != Some(b"\0asm\x01\0\0\0") {
        return Err("invalid wasm header".into());
    }

    let mut reader = Reader { bytes, position: 8 };
    let mut imported_functions = 0u32;
    let mut bodies = Vec::new();
    let mut last_section_rank = 0u8;
    let mut declared_functions = None;
    while reader.position < bytes.len() {
        let id = reader.byte()?;
        let section_length = reader.u32()? as usize;
        let section_bytes = reader.bytes(section_length)?;
        let mut section = Reader {
            bytes: section_bytes,
            position: 0,
        };

        if id > 12 {
            return Err(format!("unknown section id {id}"));
        }
        if id != 0 {
            let rank = match id {
                1..=9 => id,
                12 => 10,
                10 => 11,
                11 => 12,
                _ => return Err(format!("unknown section id {id}")),
            };
            if rank <= last_section_rank {
                return Err(format!("duplicate or out-of-order section {id}"));
            }
            last_section_rank = rank;
        }
        match id {
            2 => {
                let count = section.u32()?;
                for _ in 0..count {
                    section.name()?;
                    section.name()?;
                    match section.byte()? {
                        0 => {
                            section.u32()?;
                            imported_functions = imported_functions
                                .checked_add(1)
                                .ok_or("too many imports")?;
                        }
                        1 => {
                            section.byte()?;
                            read_limits(&mut section)?;
                        }
                        2 => read_limits(&mut section)?,
                        3 => {
                            section.byte()?;
                            section.byte()?;
                        }
                        4 => {
                            section.byte()?;
                            section.u32()?;
                        }
                        _ => return Err("invalid import kind".into()),
                    }
                }
            }
            3 => {
                let count = section.u32()? as usize;
                if count > limits.max_functions {
                    return Err("function limit exceeded".into());
                }
                for _ in 0..count {
                    section.u32()?;
                }
                declared_functions = Some(count);
            }
            10 => {
                let count = section.u32()? as usize;
                if count > limits.max_functions {
                    return Err("function limit exceeded".into());
                }
                for _ in 0..count {
                    let size = section.u32()? as usize;
                    bodies.push(section.bytes(size)?.to_vec());
                }
            }
            _ => section.position = section.bytes.len(),
        }
        if section.position != section.bytes.len() {
            return Err(format!("malformed section {id}"));
        }
    }

    if declared_functions.unwrap_or(0) != bodies.len() {
        return Err("function and code section counts differ".into());
    }

    let mut functions = Vec::with_capacity(bodies.len());
    for (body_index, body) in bodies.iter().enumerate() {
        let index = imported_functions + body_index as u32;
        let mut function = Reader {
            bytes: body,
            position: 0,
        };
        let local_groups = function.u32()?;
        for _ in 0..local_groups {
            function.u32()?;
            function.byte()?;
        }
        let mut instruction_count = 0usize;
        let (lower_fuel, upper_fuel, diagnostics) =
            match parse_sequence(&mut function, limits, &mut instruction_count, false) {
                Ok(result) => result,
                Err(error) if error == "analysis instruction limit exceeded" => {
                    function.position = body.len();
                    (
                        None,
                        None,
                        vec!["analysis instruction limit exhausted".into()],
                    )
                }
                Err(error) if error.starts_with("unsupported operator 0x") => {
                    function.position = body.len();
                    (None, None, vec![error])
                }
                Err(error) => return Err(error),
            };
        if function.position != body.len() {
            return Err(format!("trailing bytes in function {index}"));
        }
        functions.push(FunctionReport {
            index,
            lower_fuel,
            upper_fuel,
            diagnostics,
        });
    }

    let mut module_lower = Some(0u64);
    let mut module_upper = Some(0u64);
    let mut diagnostics = Vec::new();
    for function in &functions {
        module_lower = module_lower
            .zip(function.lower_fuel)
            .map(|(a, b)| a.saturating_add(b));
        module_upper = module_upper
            .zip(function.upper_fuel)
            .map(|(a, b)| a.saturating_add(b));
        diagnostics.extend(function.diagnostics.iter().cloned());
    }
    Ok(Report {
        model_version: MODEL_VERSION,
        assumptions: vec![
            "one fuel unit per supported operator",
            "each function is reported once; call multiplicity is not inferred",
            "loops and indirect calls have unknown bounds",
        ],
        functions,
        module_lower,
        module_upper,
        diagnostics,
    })
}

fn parse_sequence(
    reader: &mut Reader<'_>,
    limits: &Limits,
    count: &mut usize,
    allow_else: bool,
) -> Result<Bounds, String> {
    let (mut lower, mut upper, mut diagnostics) = (Some(0u64), Some(0u64), Vec::new());
    loop {
        let opcode = reader.byte()?;
        *count = count.saturating_add(1);
        if *count > limits.max_instructions {
            return Err("analysis instruction limit exceeded".into());
        }
        if opcode == 0x0b || (allow_else && opcode == 0x05) {
            return Ok((lower, upper, diagnostics));
        }
        match opcode {
            0x02..=0x04 => {
                signed_leb(reader, 5)?;
                let (then_lower, then_upper, then_diagnostics) =
                    parse_sequence(reader, limits, count, opcode == 0x04)?;
                diagnostics.extend(then_diagnostics);
                match opcode {
                    0x02 => add_bounds(&mut lower, &mut upper, then_lower, then_upper),
                    0x03 => {
                        lower = None;
                        upper = None;
                        diagnostics.push("loop has unknown iteration bound".into());
                    }
                    _ => {
                        let (else_lower, else_upper) =
                            if reader.bytes.get(reader.position.wrapping_sub(1)) == Some(&0x05) {
                                let result = parse_sequence(reader, limits, count, false)?;
                                diagnostics.extend(result.2);
                                (result.0, result.1)
                            } else {
                                (Some(0), Some(0))
                            };
                        lower = lower
                            .zip(then_lower.zip(else_lower).map(|(a, b)| a.min(b)))
                            .map(|(base, branch)| base.saturating_add(branch));
                        upper = upper
                            .zip(then_upper.zip(else_upper).map(|(a, b)| a.max(b)))
                            .map(|(base, branch)| base.saturating_add(branch));
                    }
                }
            }
            0x0c | 0x0d => {
                reader.u32()?;
                lower = None;
                upper = None;
                diagnostics.push("branch control flow has unknown bounds".into());
            }
            0x0e => {
                let labels = reader.u32()?;
                for _ in 0..=labels {
                    reader.u32()?;
                }
                lower = None;
                upper = None;
                diagnostics.push("branch table control flow has unknown bounds".into());
            }
            0x0f | 0x00 => {
                lower = None;
                upper = None;
                diagnostics.push("terminal control flow has unknown bounds".into());
            }
            0x10 => {
                reader.u32()?;
                lower = None;
                upper = None;
                diagnostics.push("direct call cost is not modeled".into());
            }
            0x20..=0x24 | 0xd2 => {
                reader.u32()?;
            }
            0x11 => {
                reader.u32()?;
                reader.byte()?;
                lower = None;
                upper = None;
                diagnostics.push("indirect call has unknown cost".into());
            }
            0x28..=0x3e => {
                reader.u32()?;
                reader.u32()?;
            }
            0x3f | 0x40 => {
                reader.byte()?;
            }
            0x41 => signed_leb(reader, 5)?,
            0x42 => signed_leb(reader, 10)?,
            0x43 => {
                reader.bytes(4)?;
            }
            0x44 => {
                reader.bytes(8)?;
            }
            0x1a | 0x1b | 0x45..=0xc4 | 0xd0 | 0xd1 => {}
            _ => {
                return Err(format!("unsupported operator 0x{opcode:02x}"));
            }
        }
        lower = lower.map(|value| value.saturating_add(1));
        upper = upper.map(|value| value.saturating_add(1));
    }
}

fn add_bounds(
    lower: &mut Option<u64>,
    upper: &mut Option<u64>,
    child_lower: Option<u64>,
    child_upper: Option<u64>,
) {
    *lower = lower.zip(child_lower).map(|(a, b)| a.saturating_add(b));
    *upper = upper.zip(child_upper).map(|(a, b)| a.saturating_add(b));
}

pub fn to_json(report: &Report) -> String {
    let mut output = String::new();
    write!(
        output,
        "{{\"model_version\":{},\"assumptions\":[",
        quote(report.model_version)
    )
    .unwrap();
    for (index, assumption) in report.assumptions.iter().enumerate() {
        if index != 0 {
            output.push(',');
        }
        output.push_str(&quote(assumption));
    }
    output.push_str("],\"functions\":[");
    for (index, function) in report.functions.iter().enumerate() {
        if index != 0 {
            output.push(',');
        }
        write!(
            output,
            "{{\"index\":{},\"lower_fuel\":{},\"upper_fuel\":{},\"diagnostics\":[",
            function.index,
            optional(function.lower_fuel),
            optional(function.upper_fuel)
        )
        .unwrap();
        write_strings(&mut output, &function.diagnostics);
        output.push_str("]}");
    }
    write!(
        output,
        "],\"module_lower\":{},\"module_upper\":{},\"diagnostics\":[",
        optional(report.module_lower),
        optional(report.module_upper)
    )
    .unwrap();
    write_strings(&mut output, &report.diagnostics);
    output.push_str("]}");
    output
}

fn optional(value: Option<u64>) -> String {
    value.map_or_else(|| "null".into(), |number| number.to_string())
}

fn write_strings(output: &mut String, values: &[String]) {
    for (index, value) in values.iter().enumerate() {
        if index != 0 {
            output.push(',');
        }
        output.push_str(&quote(value));
    }
}

fn quote(value: &str) -> String {
    let mut output = String::from("\"");
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character < ' ' => write!(output, "\\u{:04x}", character as u32).unwrap(),
            character => output.push(character),
        }
    }
    output.push('"');
    output
}
