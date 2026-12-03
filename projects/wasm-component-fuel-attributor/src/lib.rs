use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Resource limits applied while reading a module and analyzing its call graph.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_functions: usize,
    pub max_exports: usize,
    pub max_instructions: usize,
    pub max_section_bytes: usize,
    pub max_graph_steps: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 16 * 1024 * 1024,
            max_functions: 100_000,
            max_exports: 10_000,
            max_instructions: 1_000_000,
            max_section_bytes: 16 * 1024 * 1024,
            max_graph_steps: 2_000_000,
        }
    }
}

/// Configurable static cost assigned to each decoded operator class.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CostModel {
    pub control: u64,
    pub call: u64,
    pub local_global: u64,
    pub load_store: u64,
    pub constant: u64,
    pub numeric: u64,
    pub conversion: u64,
    /// Host costs keyed by the exact module.field import name.
    pub host_calls: BTreeMap<String, u64>,
    pub default_host_call: u64,
}

impl Default for CostModel {
    fn default() -> Self {
        Self {
            control: 1,
            call: 3,
            local_global: 1,
            load_store: 2,
            constant: 1,
            numeric: 1,
            conversion: 1,
            host_calls: BTreeMap::new(),
            default_host_call: 100,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionEstimate {
    pub index: u32,
    pub name: String,
    pub imported: bool,
    pub local_fuel: u64,
    pub reachable_exports: Vec<String>,
    pub calls: Vec<u32>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportEstimate {
    pub name: String,
    pub function: u32,
    /// None means static analysis cannot establish a finite upper estimate.
    pub fuel: Option<u64>,
    /// Highest-cost known call chain, beginning with the exported function.
    pub dominant_path: Vec<String>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub schema_version: u32,
    pub functions: Vec<FunctionEstimate>,
    pub exports: Vec<ExportEstimate>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone)]
struct Function {
    name: String,
    imported: bool,
    local_fuel: u64,
    calls: Vec<u32>,
    indirect_call: bool,
    diagnostics: Vec<Diagnostic>,
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, String> {
        let byte = *self.bytes.get(self.pos).ok_or("truncated binary")?;
        self.pos += 1;
        Ok(byte)
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(length).ok_or("length overflow")?;
        let bytes = self
            .bytes
            .get(self.pos..end)
            .ok_or("section exceeds input")?;
        self.pos = end;
        Ok(bytes)
    }

    fn u32(&mut self) -> Result<u32, String> {
        let mut value = 0u32;
        for byte_index in 0..5 {
            let byte = self.byte()?;
            if byte_index == 4 && byte & 0xf0 != 0 {
                return Err("u32 LEB overflow".into());
            }
            value |= u32::from(byte & 0x7f) << (byte_index * 7);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err("invalid u32 LEB".into())
    }

    fn signed(&mut self, bits: u32) -> Result<i64, String> {
        let max_bytes = bits.div_ceil(7) as usize;
        let mut value = 0i128;
        let mut shift = 0u32;

        for _ in 0..max_bytes {
            let byte = self.byte()?;
            value |= i128::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                if byte & 0x40 != 0 {
                    value |= !0i128 << shift;
                }
                let minimum = -(1i128 << (bits - 1));
                let maximum = (1i128 << (bits - 1)) - 1;
                if !(minimum..=maximum).contains(&value) {
                    return Err(format!("signed i{bits} LEB overflow"));
                }
                return i64::try_from(value).map_err(|_| format!("signed i{bits} LEB overflow"));
            }
        }

        Err(format!("invalid signed i{bits} LEB"))
    }

    fn name(&mut self) -> Result<String, String> {
        let length = self.u32()? as usize;
        String::from_utf8(self.take(length)?.to_vec()).map_err(|_| "invalid UTF-8 name".into())
    }

    fn done(&self) -> bool {
        self.pos == self.bytes.len()
    }
}

fn diagnostic(code: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        message: message.into(),
    }
}

fn value_type(reader: &mut Reader<'_>) -> Result<u8, String> {
    let value_type = reader.byte()?;
    match value_type {
        0x7f | 0x7e | 0x7d | 0x7c | 0x7b | 0x70 | 0x6f => Ok(value_type),
        other => Err(format!("unsupported or invalid value type 0x{other:02x}")),
    }
}

fn reference_type(reader: &mut Reader<'_>) -> Result<u8, String> {
    let value_type = value_type(reader)?;
    if matches!(value_type, 0x70 | 0x6f) {
        Ok(value_type)
    } else {
        Err(format!(
            "expected a reference type, found 0x{value_type:02x}"
        ))
    }
}

fn parse_limits(reader: &mut Reader<'_>, is_memory: bool) -> Result<(), String> {
    let flags = reader.u32()?;
    if flags & !1 != 0 {
        if is_memory && flags & 2 != 0 {
            return Err("unsupported shared memory".into());
        }
        if is_memory && flags & 4 != 0 {
            return Err("unsupported memory64 limits".into());
        }
        return Err(format!("unsupported limits flags 0x{flags:x}"));
    }

    let minimum = reader.u32()?;
    if flags & 1 != 0 {
        let maximum = reader.u32()?;
        if maximum < minimum {
            return Err("limits maximum is smaller than minimum".into());
        }
    }
    Ok(())
}

fn parse_block_type(reader: &mut Reader<'_>) -> Result<(), String> {
    let first = reader.byte()?;
    if first == 0x40 {
        return Ok(());
    }
    if matches!(first, 0x7f | 0x7e | 0x7d | 0x7c | 0x7b | 0x70 | 0x6f) {
        return Ok(());
    }
    if first & 0x80 != 0 {
        return Err("unsupported block type index encoding".into());
    }
    Err(format!("unsupported block type 0x{first:02x}"))
}

fn parse_const_expression(reader: &mut Reader<'_>) -> Result<(), String> {
    let opcode = reader.byte()?;
    match opcode {
        0x41 => {
            reader.signed(32)?;
        }
        0x42 => {
            reader.signed(64)?;
        }
        0x43 => {
            reader.take(4)?;
        }
        0x44 => {
            reader.take(8)?;
        }
        0x23 | 0xd2 => {
            reader.u32()?;
        }
        0xd0 => {
            reference_type(reader)?;
        }
        other => {
            return Err(format!(
                "unsupported constant-expression operator 0x{other:02x}"
            ))
        }
    }
    if reader.byte()? != 0x0b {
        return Err("constant expression must end after one operator".into());
    }
    Ok(())
}

fn parse_element_section(
    reader: &mut Reader<'_>,
    table_count: u32,
    max_references: usize,
) -> Result<(u32, Vec<u32>), String> {
    let segment_count = reader.u32()?;
    let mut function_indices = Vec::new();

    for _ in 0..segment_count {
        let flags = reader.u32()?;
        if flags > 7 {
            return Err(format!("unsupported element segment flags {flags}"));
        }

        match flags {
            0 => {
                if table_count == 0 {
                    return Err("active element segment requires table 0".into());
                }
                parse_const_expression(reader)?;
            }
            1 | 3 => {
                if reader.byte()? != 0 {
                    return Err("unsupported element kind".into());
                }
            }
            2 => {
                let table = reader.u32()?;
                if table >= table_count {
                    return Err(format!("element segment table index {table} out of range"));
                }
                parse_const_expression(reader)?;
                if reader.byte()? != 0 {
                    return Err("unsupported element kind".into());
                }
            }
            4 => {
                if table_count == 0 {
                    return Err("active element segment requires table 0".into());
                }
                parse_const_expression(reader)?;
            }
            5 => {
                reference_type(reader)?;
            }
            6 => {
                let table = reader.u32()?;
                if table >= table_count {
                    return Err(format!("element segment table index {table} out of range"));
                }
                parse_const_expression(reader)?;
                reference_type(reader)?;
            }
            7 => {
                reference_type(reader)?;
            }
            _ => unreachable!(),
        }

        let item_count = reader.u32()?;
        for _ in 0..item_count {
            if flags <= 3 {
                if function_indices.len() >= max_references {
                    return Err("element function reference limit exceeded".into());
                }
                function_indices.push(reader.u32()?);
            } else {
                parse_const_expression(reader)?;
            }
        }
    }

    Ok((segment_count, function_indices))
}

fn parse_data_section(reader: &mut Reader<'_>, memory_count: u32) -> Result<u32, String> {
    let segment_count = reader.u32()?;
    for _ in 0..segment_count {
        match reader.u32()? {
            0 => {
                if memory_count == 0 {
                    return Err("active data segment requires memory 0".into());
                }
                parse_const_expression(reader)?;
            }
            1 => {}
            2 => {
                let memory = reader.u32()?;
                if memory >= memory_count {
                    return Err(format!("data segment memory index {memory} out of range"));
                }
                parse_const_expression(reader)?;
            }
            flags => return Err(format!("unsupported data segment flags {flags}")),
        }
        let data_length = reader.u32()? as usize;
        reader.take(data_length)?;
    }
    Ok(segment_count)
}

#[derive(Clone, Copy)]
enum ControlKind {
    Function,
    Block,
    Loop,
    If,
}

struct ControlFrame {
    kind: ControlKind,
    has_else: bool,
}

struct DecodedBody {
    local_fuel: u64,
    calls: Vec<u32>,
    indirect_call: bool,
    diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Copy)]
struct BodyContext {
    type_count: usize,
    table_count: u32,
    memory_count: u32,
    element_count: u32,
    data_count: Option<u32>,
}

fn decode_body(
    body: &[u8],
    model: &CostModel,
    instruction_budget: &mut usize,
    context: BodyContext,
) -> Result<DecodedBody, String> {
    let mut reader = Reader {
        bytes: body,
        pos: 0,
    };
    let local_groups = reader.u32()?;
    if local_groups as usize > body.len() {
        return Err("impossible local group count".into());
    }
    for _ in 0..local_groups {
        reader.u32()?;
        value_type(&mut reader)?;
    }

    let mut local_fuel = 0u64;
    let mut calls = Vec::new();
    let mut indirect_call = false;
    let mut diagnostics = Vec::new();
    let mut controls = vec![ControlFrame {
        kind: ControlKind::Function,
        has_else: false,
    }];

    while !reader.done() {
        if *instruction_budget == 0 {
            return Err("instruction analysis limit exceeded".into());
        }
        *instruction_budget -= 1;

        let opcode = reader.byte()?;
        let cost = match opcode {
            0x00 | 0x01 | 0x0f => model.control,
            0x02..=0x04 => {
                parse_block_type(&mut reader)?;
                let kind = match opcode {
                    0x02 => ControlKind::Block,
                    0x03 => ControlKind::Loop,
                    _ => ControlKind::If,
                };
                controls.push(ControlFrame {
                    kind,
                    has_else: false,
                });
                model.control
            }
            0x05 => {
                let frame = controls.last_mut().ok_or("else without an open if")?;
                if !matches!(frame.kind, ControlKind::If) || frame.has_else {
                    return Err("else without an unmatched if".into());
                }
                frame.has_else = true;
                model.control
            }
            0x0b => {
                controls.pop().ok_or("function end without an open frame")?;
                if controls.is_empty() {
                    if !reader.done() {
                        return Err("trailing bytes after function end".into());
                    }
                    local_fuel = local_fuel
                        .checked_add(model.control)
                        .ok_or("fuel estimate overflow")?;
                    break;
                }
                model.control
            }
            0x0c | 0x0d => {
                let depth = reader.u32()? as usize;
                if depth >= controls.len() {
                    return Err(format!("branch depth {depth} is out of range"));
                }
                model.control
            }
            0x0e => {
                let label_count = reader.u32()?;
                for _ in 0..=label_count {
                    let depth = reader.u32()? as usize;
                    if depth >= controls.len() {
                        return Err(format!("branch depth {depth} is out of range"));
                    }
                }
                model.control
            }
            0x10 => {
                calls.push(reader.u32()?);
                model.call
            }
            0x11 => {
                let type_index = reader.u32()?;
                if type_index as usize >= context.type_count {
                    return Err(format!(
                        "call_indirect type index {type_index} out of range"
                    ));
                }
                let table_index = reader.u32()?;
                if table_index >= context.table_count {
                    return Err(format!(
                        "call_indirect table index {table_index} out of range"
                    ));
                }
                if !indirect_call {
                    diagnostics.push(diagnostic(
                        "indirect_call",
                        "call_indirect target is unknown, so its possible callee costs are not included",
                    ));
                }
                indirect_call = true;
                model.call
            }
            0x1a | 0x1b => model.control,
            0x20..=0x24 => {
                reader.u32()?;
                model.local_global
            }
            0x28..=0x3e => {
                reader.u32()?;
                reader.u32()?;
                if context.memory_count == 0 {
                    return Err("memory instruction requires a declared memory".into());
                }
                model.load_store
            }
            0x3f | 0x40 => {
                if reader.byte()? != 0 || context.memory_count == 0 {
                    return Err("unsupported nonzero memory index".into());
                }
                model.load_store
            }
            0x41 => {
                reader.signed(32)?;
                model.constant
            }
            0x42 => {
                reader.signed(64)?;
                model.constant
            }
            0x43 => {
                reader.take(4)?;
                model.constant
            }
            0x44 => {
                reader.take(8)?;
                model.constant
            }
            0x45..=0xa6 => model.numeric,
            0xa7..=0xc4 => model.conversion,
            0xd0 => {
                reference_type(&mut reader)?;
                model.local_global
            }
            0xd1 => model.local_global,
            0xd2 => {
                reader.u32()?;
                model.local_global
            }
            0xfc => decode_bulk_operator(&mut reader, model, context)?,
            0x07..=0x0a | 0x12..=0x19 | 0x25..=0x26 | 0xd3..=0xd4 => {
                return Err(format!(
                    "unsupported WebAssembly proposal operator 0x{opcode:02x}"
                ));
            }
            other => return Err(format!("unsupported WebAssembly operator 0x{other:02x}")),
        };

        local_fuel = local_fuel
            .checked_add(cost)
            .ok_or("fuel estimate overflow")?;
    }

    if !controls.is_empty() {
        return Err("function body missing end opcode".into());
    }

    Ok(DecodedBody {
        local_fuel,
        calls,
        indirect_call,
        diagnostics,
    })
}

fn decode_bulk_operator(
    reader: &mut Reader<'_>,
    model: &CostModel,
    context: BodyContext,
) -> Result<u64, String> {
    let subopcode = reader.u32()?;
    let cost = match subopcode {
        0..=7 => model.conversion,
        8 => {
            let data_index = reader.u32()?;
            let Some(data_count) = context.data_count else {
                return Err("memory.init requires the data count section".into());
            };
            if data_index >= data_count {
                return Err(format!("memory.init data index {data_index} out of range"));
            }
            if reader.u32()? != 0 {
                return Err("unsupported nonzero memory index".into());
            }
            if context.memory_count == 0 {
                return Err("memory.init requires a declared memory".into());
            }
            model.load_store
        }
        9 => {
            let data_index = reader.u32()?;
            let Some(data_count) = context.data_count else {
                return Err("data.drop requires the data count section".into());
            };
            if data_index >= data_count {
                return Err(format!("data.drop data index {data_index} out of range"));
            }
            model.load_store
        }
        10 => {
            if reader.u32()? != 0 || reader.u32()? != 0 {
                return Err("unsupported nonzero memory index".into());
            }
            if context.memory_count == 0 {
                return Err("memory.copy requires a declared memory".into());
            }
            model.load_store
        }
        11 => {
            if reader.u32()? != 0 {
                return Err("unsupported nonzero memory index".into());
            }
            if context.memory_count == 0 {
                return Err("memory.fill requires a declared memory".into());
            }
            model.load_store
        }
        12 => {
            let element_index = reader.u32()?;
            if element_index >= context.element_count {
                return Err(format!(
                    "table.init element index {element_index} out of range"
                ));
            }
            let table_index = reader.u32()?;
            if table_index >= context.table_count {
                return Err(format!("table.init table index {table_index} out of range"));
            }
            model.load_store
        }
        13 => {
            let element_index = reader.u32()?;
            if element_index >= context.element_count {
                return Err(format!("elem.drop index {element_index} out of range"));
            }
            model.load_store
        }
        14 => {
            let destination = reader.u32()?;
            let source = reader.u32()?;
            if destination >= context.table_count || source >= context.table_count {
                return Err("table.copy table index out of range".into());
            }
            model.load_store
        }
        15..=17 => {
            let table = reader.u32()?;
            if table >= context.table_count {
                return Err(format!("table operator index {table} out of range"));
            }
            model.load_store
        }
        other => return Err(format!("unsupported 0xfc operator {other}")),
    };
    Ok(cost)
}

fn section_rank(section_id: u8) -> Option<u8> {
    match section_id {
        1..=9 => Some(section_id),
        12 => Some(10),
        10 => Some(11),
        11 => Some(12),
        _ => None,
    }
}

fn parse_type_section(reader: &mut Reader<'_>) -> Result<usize, String> {
    let type_count = reader.u32()?;
    for _ in 0..type_count {
        if reader.byte()? != 0x60 {
            return Err("unsupported recursive or non-function type".into());
        }
        let parameter_count = reader.u32()?;
        for _ in 0..parameter_count {
            value_type(reader)?;
        }
        let result_count = reader.u32()?;
        for _ in 0..result_count {
            value_type(reader)?;
        }
    }
    Ok(type_count as usize)
}

fn parse_import_section(
    reader: &mut Reader<'_>,
    functions: &mut Vec<Function>,
    function_types: &mut Vec<u32>,
    model: &CostModel,
    max_functions: usize,
) -> Result<(), String> {
    let import_count = reader.u32()?;
    for _ in 0..import_count {
        let module = reader.name()?;
        let field = reader.name()?;
        let kind = reader.byte()?;
        if kind != 0 {
            return Err(format!(
                "unsupported non-function import kind {kind} for {module}.{field}"
            ));
        }
        if functions.len() >= max_functions {
            return Err("function limit exceeded".into());
        }
        let type_index = reader.u32()?;
        let name = format!("{module}.{field}");
        let local_fuel = model
            .host_calls
            .get(&name)
            .copied()
            .unwrap_or(model.default_host_call);
        functions.push(Function {
            name,
            imported: true,
            local_fuel,
            calls: Vec::new(),
            indirect_call: false,
            diagnostics: Vec::new(),
        });
        function_types.push(type_index);
    }
    Ok(())
}

/// Analyze a WebAssembly core module. Component binaries and unsupported proposals are rejected
/// with explicit diagnostics. Loop iterations and input-dependent repetition are not multiplied.
pub fn analyze(bytes: &[u8], model: &CostModel, limits: &Limits) -> Result<Report, String> {
    if bytes.len() > limits.max_bytes {
        return Err("module byte limit exceeded".into());
    }
    if bytes.get(..8) != Some(b"\0asm\x01\0\0\0") {
        return Err(
            "unsupported input: expected WebAssembly core module version 1; component binaries are not decoded"
                .into(),
        );
    }

    let mut reader = Reader { bytes, pos: 8 };
    let mut functions = Vec::new();
    let mut function_types = Vec::new();
    let mut defined_types = Vec::new();
    let mut bodies = Vec::new();
    let mut exports = Vec::new();
    let mut export_names = BTreeSet::new();
    let mut names = BTreeMap::<u32, String>::new();
    let mut element_functions = Vec::new();
    let mut element_count = 0u32;
    let mut table_count = 0u32;
    let mut memory_count = 0u32;
    let mut type_count = 0usize;
    let mut declared_data_count = None;
    let mut actual_data_count = None;
    let mut start_function = None;
    let mut last_rank = 0u8;

    while !reader.done() {
        let section_id = reader.byte()?;
        let section_length = reader.u32()? as usize;
        if section_length > limits.max_section_bytes {
            return Err("section byte limit exceeded".into());
        }
        let section_bytes = reader.take(section_length)?;
        let mut section = Reader {
            bytes: section_bytes,
            pos: 0,
        };

        if section_id > 12 {
            return Err(format!("unsupported section id {section_id}"));
        }
        if section_id != 0 {
            let rank = section_rank(section_id)
                .ok_or_else(|| format!("unsupported section id {section_id}"))?;
            if rank <= last_rank {
                return Err(format!("duplicate or out-of-order section {section_id}"));
            }
            last_rank = rank;
        }

        match section_id {
            0 => {
                let custom_name = section.name()?;
                if custom_name == "name" {
                    while !section.done() {
                        let subsection_id = section.byte()?;
                        let subsection_length = section.u32()? as usize;
                        let mut subsection = Reader {
                            bytes: section.take(subsection_length)?,
                            pos: 0,
                        };
                        if subsection_id == 1 {
                            let count = subsection.u32()?;
                            for _ in 0..count {
                                names.insert(subsection.u32()?, subsection.name()?);
                            }
                            if !subsection.done() {
                                return Err("malformed function name subsection".into());
                            }
                        }
                    }
                } else {
                    section.pos = section.bytes.len();
                }
            }
            1 => type_count = parse_type_section(&mut section)?,
            2 => parse_import_section(
                &mut section,
                &mut functions,
                &mut function_types,
                model,
                limits.max_functions,
            )?,
            3 => {
                let count = section.u32()? as usize;
                if count
                    .checked_add(functions.len())
                    .is_none_or(|total| total > limits.max_functions)
                {
                    return Err("function limit exceeded".into());
                }
                for _ in 0..count {
                    defined_types.push(section.u32()?);
                }
            }
            4 => {
                let count = section.u32()?;
                for _ in 0..count {
                    let table_type = value_type(&mut section)?;
                    if !matches!(table_type, 0x70 | 0x6f) {
                        return Err("unsupported table reference type".into());
                    }
                    parse_limits(&mut section, false)?;
                    table_count = table_count.checked_add(1).ok_or("table count overflow")?;
                }
            }
            5 => {
                let count = section.u32()?;
                if count > 1 {
                    return Err("unsupported multiple memories".into());
                }
                for _ in 0..count {
                    parse_limits(&mut section, true)?;
                    memory_count = memory_count.checked_add(1).ok_or("memory count overflow")?;
                }
            }
            6 => {
                let count = section.u32()?;
                for _ in 0..count {
                    value_type(&mut section)?;
                    if section.byte()? > 1 {
                        return Err("invalid global mutability".into());
                    }
                    parse_const_expression(&mut section)?;
                }
            }
            7 => {
                let count = section.u32()? as usize;
                if count > limits.max_exports {
                    return Err("export limit exceeded".into());
                }
                for _ in 0..count {
                    let name = section.name()?;
                    let kind = section.byte()?;
                    let index = section.u32()?;
                    if kind != 0 {
                        return Err(format!(
                            "unsupported non-function export kind {kind} for {name}"
                        ));
                    }
                    if !export_names.insert(name.clone()) {
                        return Err(format!("duplicate export name {name}"));
                    }
                    exports.push((name, index));
                }
            }
            8 => start_function = Some(section.u32()?),
            9 => {
                let (count, references) =
                    parse_element_section(&mut section, table_count, limits.max_functions)?;
                element_count = count;
                element_functions = references;
            }
            10 => {
                let count = section.u32()? as usize;
                if count > limits.max_functions {
                    return Err("function limit exceeded".into());
                }
                for _ in 0..count {
                    let body_length = section.u32()? as usize;
                    bodies.push(section.take(body_length)?.to_vec());
                }
            }
            11 => actual_data_count = Some(parse_data_section(&mut section, memory_count)?),
            12 => declared_data_count = Some(section.u32()?),
            _ => unreachable!(),
        }

        if !section.done() {
            return Err(format!("malformed section {section_id}"));
        }
    }

    if functions.len() + defined_types.len() > limits.max_functions {
        return Err("function limit exceeded".into());
    }
    if bodies.len() != defined_types.len() {
        return Err("function and code section counts differ".into());
    }
    if let Some(declared) = declared_data_count {
        if declared != actual_data_count.unwrap_or(0) {
            return Err("data count and data section counts differ".into());
        }
    }
    for type_index in function_types.iter().chain(&defined_types) {
        if *type_index as usize >= type_count {
            return Err(format!("function type index {type_index} out of range"));
        }
    }

    let import_count = functions.len();
    let mut instruction_budget = limits.max_instructions;
    for (body_index, body) in bodies.iter().enumerate() {
        let function_index = import_count + body_index;
        let decoded = decode_body(
            body,
            model,
            &mut instruction_budget,
            BodyContext {
                type_count,
                table_count,
                memory_count,
                element_count,
                data_count: declared_data_count,
            },
        )
        .map_err(|error| format!("malformed/unsupported function {function_index}: {error}"))?;
        functions.push(Function {
            name: names
                .get(&(function_index as u32))
                .cloned()
                .unwrap_or_else(|| format!("func[{function_index}]")),
            imported: false,
            local_fuel: decoded.local_fuel,
            calls: decoded.calls,
            indirect_call: decoded.indirect_call,
            diagnostics: decoded.diagnostics,
        });
    }

    for function in &functions {
        for &callee in &function.calls {
            if callee as usize >= functions.len() {
                return Err(format!("function call index {callee} out of range"));
            }
        }
    }
    for function_index in element_functions {
        if function_index as usize >= functions.len() {
            return Err(format!(
                "element function index {function_index} out of range"
            ));
        }
    }
    for (name, function_index) in &exports {
        if *function_index as usize >= functions.len() {
            return Err(format!(
                "export {name} function index {function_index} out of range"
            ));
        }
    }
    if let Some(function_index) = start_function {
        if function_index as usize >= functions.len() {
            return Err(format!(
                "start function index {function_index} out of range"
            ));
        }
    }

    let mut reachable_exports = vec![BTreeSet::<String>::new(); functions.len()];
    let mut graph_steps = 0usize;
    let mut export_estimates = Vec::with_capacity(exports.len());
    for (name, root) in exports {
        let reachable = reachable_functions(root as usize, &functions, limits, &mut graph_steps)?;
        for &function_index in &reachable {
            reachable_exports[function_index].insert(name.clone());
        }
        let estimate = estimate_export(
            root as usize,
            &reachable,
            &functions,
            limits,
            &mut graph_steps,
        )?;
        export_estimates.push(ExportEstimate {
            name,
            function: root,
            fuel: estimate.fuel,
            dominant_path: estimate
                .dominant_path
                .into_iter()
                .map(|function_index| functions[function_index].name.clone())
                .collect(),
            diagnostics: estimate.diagnostics,
        });
    }
    export_estimates.sort_by(|left, right| left.name.cmp(&right.name));

    let function_estimates = functions
        .iter()
        .enumerate()
        .map(|(index, function)| FunctionEstimate {
            index: index as u32,
            name: function.name.clone(),
            imported: function.imported,
            local_fuel: function.local_fuel,
            reachable_exports: reachable_exports[index].iter().cloned().collect(),
            calls: function.calls.clone(),
            diagnostics: function.diagnostics.clone(),
        })
        .collect();

    let mut report_diagnostics = vec![diagnostic(
        "static_estimate",
        "Each decoded operator is charged once; loop iterations, branches, and input-dependent repetition are not multiplied.",
    )];
    if start_function.is_some() {
        report_diagnostics.push(diagnostic(
            "start_function_excluded",
            "The module start function executes during instantiation and is not attributed to exported operations.",
        ));
    }

    Ok(Report {
        schema_version: 1,
        functions: function_estimates,
        exports: export_estimates,
        diagnostics: report_diagnostics,
    })
}

fn charge_graph_step(steps: &mut usize, limits: &Limits) -> Result<(), String> {
    *steps = steps
        .checked_add(1)
        .ok_or("call graph analysis work overflow")?;
    if *steps > limits.max_graph_steps {
        return Err("call graph analysis limit exceeded".into());
    }
    Ok(())
}

fn reachable_functions(
    root: usize,
    functions: &[Function],
    limits: &Limits,
    graph_steps: &mut usize,
) -> Result<BTreeSet<usize>, String> {
    let mut reachable = BTreeSet::new();
    let mut pending = vec![root];
    while let Some(function_index) = pending.pop() {
        if !reachable.insert(function_index) {
            continue;
        }
        charge_graph_step(graph_steps, limits)?;
        for &callee in &functions[function_index].calls {
            charge_graph_step(graph_steps, limits)?;
            pending.push(callee as usize);
        }
    }
    Ok(reachable)
}

struct ExportComputation {
    fuel: Option<u64>,
    dominant_path: Vec<usize>,
    diagnostics: Vec<Diagnostic>,
}

fn estimate_export(
    root: usize,
    reachable: &BTreeSet<usize>,
    functions: &[Function],
    limits: &Limits,
    graph_steps: &mut usize,
) -> Result<ExportComputation, String> {
    let nodes: Vec<usize> = reachable.iter().copied().collect();
    let positions: HashMap<usize, usize> = nodes
        .iter()
        .enumerate()
        .map(|(position, function_index)| (*function_index, position))
        .collect();
    let mut indegree = vec![0usize; nodes.len()];
    let mut has_indirect = false;
    let mut diagnostics = Vec::new();

    for &function_index in reachable {
        has_indirect |= functions[function_index].indirect_call;
        diagnostics.extend(functions[function_index].diagnostics.iter().cloned());
        for &callee in &functions[function_index].calls {
            charge_graph_step(graph_steps, limits)?;
            let callee = callee as usize;
            if let Some(&callee_position) = positions.get(&callee) {
                indegree[callee_position] = indegree[callee_position]
                    .checked_add(1)
                    .ok_or("call graph indegree overflow")?;
            }
        }
    }

    let mut ready = BTreeSet::new();
    for (position, &function_index) in nodes.iter().enumerate() {
        if indegree[position] == 0 {
            ready.insert(function_index);
        }
    }

    let mut topological = Vec::with_capacity(reachable.len());
    while let Some(function_index) = ready.pop_first() {
        topological.push(function_index);
        for &callee in &functions[function_index].calls {
            charge_graph_step(graph_steps, limits)?;
            let callee = callee as usize;
            if let Some(&callee_position) = positions.get(&callee) {
                indegree[callee_position] -= 1;
                if indegree[callee_position] == 0 {
                    ready.insert(callee);
                }
            }
        }
    }

    let has_recursion = topological.len() != reachable.len();
    let mut totals = vec![None; nodes.len()];
    let mut path_costs = vec![0u64; nodes.len()];
    let mut next_call = vec![None; nodes.len()];
    let mut overflow = false;

    if !has_recursion {
        for &function_index in topological.iter().rev() {
            let function = &functions[function_index];
            let mut total = function.local_fuel;
            let mut best_child = None;
            let mut best_child_cost = 0u64;

            for &callee in &function.calls {
                let callee = callee as usize;
                let child_position = positions[&callee];
                let child_total = totals[child_position].ok_or("invalid call graph order")?;
                match total.checked_add(child_total) {
                    Some(value) => total = value,
                    None => overflow = true,
                }

                let child_path_cost = path_costs[child_position];
                if best_child.is_none()
                    || child_path_cost > best_child_cost
                    || (child_path_cost == best_child_cost && Some(callee) < best_child)
                {
                    best_child = Some(callee);
                    best_child_cost = child_path_cost;
                }
            }

            match function.local_fuel.checked_add(best_child_cost) {
                Some(path_cost) => path_costs[positions[&function_index]] = path_cost,
                None => overflow = true,
            }
            next_call[positions[&function_index]] = best_child;
            totals[positions[&function_index]] = Some(total);
        }
    }

    if has_recursion {
        diagnostics.push(diagnostic(
            "recursion",
            "A reachable direct-call cycle has no finite static invocation bound.",
        ));
    }
    if overflow {
        diagnostics.push(diagnostic(
            "fuel_overflow",
            "The configured fuel estimate exceeds the u64 range.",
        ));
    }
    if has_indirect {
        diagnostics.push(diagnostic(
            "indirect_call",
            "A reachable indirect call has unknown targets and may add unbounded callee cost.",
        ));
    }

    diagnostics.sort_by(|left, right| {
        left.code
            .cmp(&right.code)
            .then(left.message.cmp(&right.message))
    });
    diagnostics.dedup();

    let mut dominant_path = Vec::new();
    if !has_recursion {
        let mut current = Some(root);
        while let Some(function_index) = current {
            dominant_path.push(function_index);
            current = next_call[positions[&function_index]];
        }
    }

    let fuel = if has_recursion || has_indirect || overflow {
        None
    } else {
        totals[positions[&root]]
    };
    Ok(ExportComputation {
        fuel,
        dominant_path,
        diagnostics,
    })
}
