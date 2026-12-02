use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, SeekFrom};

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_bytes: u64,
    pub max_nesting: usize,
    pub max_fields: usize,
    pub max_string_bytes: usize,
    pub max_diagnostics: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 256 * 1024 * 1024,
            max_nesting: 64,
            max_fields: 2_000_000,
            max_string_bytes: 1_048_576,
            max_diagnostics: 1000,
        }
    }
}

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub path: String,
    pub message: String,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub valid: bool,
    pub nodes: Vec<NodeInfo>,
    pub values: Vec<ValueInfo>,
    pub initializers: Vec<InitializerInfo>,
    pub opsets: BTreeMap<String, i64>,
    pub operators: BTreeMap<String, usize>,
    pub tensor_summary: TensorSummary,
    pub diagnostics: Vec<Diagnostic>,
    pub diagnostics_truncated: bool,
}
#[derive(Debug, Serialize, Clone, Default)]
pub struct NodeInfo {
    pub name: String,
    pub op_type: String,
    pub domain: String,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
}
#[derive(Debug, Serialize, Clone, Default)]
pub struct ValueInfo {
    pub name: String,
    pub dimensions: Option<Vec<Option<i64>>>,
    pub role: String,
}
#[derive(Debug, Serialize, Clone, Default)]
pub struct InitializerInfo {
    pub name: String,
    pub data_type: i64,
    pub dimensions: Vec<i64>,
    pub external_data: Vec<String>,
}
#[derive(Debug, Serialize, Default)]
pub struct TensorSummary {
    pub initializers: usize,
    pub known_elements: u64,
    pub external_initializers: usize,
}

#[derive(Debug)]
struct Wire<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> Wire<'a> {
    fn varint(&mut self) -> Result<u64, String> {
        let mut v = 0u64;
        for i in 0..10 {
            let x = *self.b.get(self.p).ok_or("truncated varint")?;
            self.p += 1;
            if i == 9 && x > 1 {
                return Err("varint overflow".into());
            }
            v |= ((x & 127) as u64) << (i * 7);
            if x < 128 {
                return Ok(v);
            }
        }
        Err("varint overflow".into())
    }
    fn field(&mut self) -> Result<(u32, u8), String> {
        let k = self.varint()?;
        let n = (k >> 3) as u32;
        let w = (k & 7) as u8;
        if n == 0 || n > 536_870_911 {
            return Err("invalid protobuf field number".into());
        }
        Ok((n, w))
    }
    fn bytes(&mut self, lim: usize) -> Result<&'a [u8], String> {
        let n = usize::try_from(self.varint()?).map_err(|_| "length overflow")?;
        if n > lim {
            return Err("string or submessage limit exceeded".into());
        }
        let e = self.p.checked_add(n).ok_or("length overflow")?;
        let v = self
            .b
            .get(self.p..e)
            .ok_or("truncated length-delimited field")?;
        self.p = e;
        Ok(v)
    }
    fn skip(&mut self, w: u8) -> Result<(), String> {
        match w {
            0 => {
                self.varint()?;
            }
            1 => self.p = self.p.checked_add(8).ok_or("offset overflow")?,
            2 => {
                let n = usize::try_from(self.varint()?).map_err(|_| "length overflow")?;
                self.p = self.p.checked_add(n).ok_or("offset overflow")?;
            }
            5 => self.p = self.p.checked_add(4).ok_or("offset overflow")?,
            _ => return Err("unsupported protobuf wire type".into()),
        }
        if self.p > self.b.len() {
            return Err("truncated protobuf field".into());
        }
        Ok(())
    }
}
#[derive(Default)]
struct Tensor {
    name: String,
    ty: i64,
    dims: Vec<i64>,
    external: Vec<String>,
}
fn string(w: &mut Wire<'_>, l: &Limits) -> Result<String, String> {
    let b = w.bytes(l.max_string_bytes)?;
    String::from_utf8(b.to_vec()).map_err(|_| "invalid UTF-8 metadata string".into())
}
fn fields<'a>(
    b: &'a [u8],
    l: &Limits,
    _count: &mut usize,
    depth: usize,
) -> Result<Wire<'a>, String> {
    if depth > l.max_nesting {
        return Err("nesting limit exceeded".into());
    }
    Ok(Wire { b, p: 0 })
}
fn parse_tensor(b: &[u8], l: &Limits, c: &mut usize, d: usize) -> Result<Tensor, String> {
    let mut w = fields(b, l, c, d)?;
    let mut t = Tensor::default();
    while w.p < w.b.len() {
        *c += 1;
        if *c > l.max_fields {
            return Err("field-count limit exceeded".into());
        }
        let (f, wire) = w.field()?;
        match (f, wire) {
            (1, 2) => {
                let x = w.bytes(l.max_string_bytes)?;
                let mut q = Wire { b: x, p: 0 };
                while q.p < q.b.len() {
                    t.dims.push(q.varint()? as i64)
                }
            }
            (1, 0) => t.dims.push(w.varint()? as i64),
            (2, 0) => t.ty = w.varint()? as i64,
            (8, 2) => t.name = string(&mut w, l)?,
            (9, 2) | (4, 2) | (5, 2) | (6, 2) | (7, 2) => {
                let n = usize::try_from(w.varint()?).map_err(|_| "payload length overflow")?;
                w.p = w.p.checked_add(n).ok_or("payload offset overflow")?;
                if w.p > w.b.len() {
                    return Err("truncated tensor payload".into());
                }
            }
            (13, 2) => {
                let x = w.bytes(l.max_string_bytes)?;
                let mut q = Wire { b: x, p: 0 };
                let (mut key, mut val) = (String::new(), String::new());
                while q.p < q.b.len() {
                    *c += 1;
                    if *c > l.max_fields {
                        return Err("field-count limit exceeded".into());
                    }
                    let (ff, ww) = q.field()?;
                    match (ff, ww) {
                        (1, 2) => key = string(&mut q, l)?,
                        (2, 2) => val = string(&mut q, l)?,
                        _ => q.skip(ww)?,
                    }
                }
                if key == "location" {
                    t.external.push(val)
                }
            }
            _ => w.skip(wire)?,
        }
    }
    Ok(t)
}
#[derive(Default)]
struct Graph {
    nodes: Vec<NodeInfo>,
    inputs: Vec<ValueInfo>,
    outputs: Vec<ValueInfo>,
    values: Vec<ValueInfo>,
    tensors: Vec<InitializerInfo>,
}
fn parse_value(
    b: &[u8],
    role: &str,
    l: &Limits,
    c: &mut usize,
    d: usize,
) -> Result<ValueInfo, String> {
    let mut w = fields(b, l, c, d)?;
    let mut v = ValueInfo {
        role: role.into(),
        ..Default::default()
    };
    while w.p < w.b.len() {
        *c += 1;
        if *c > l.max_fields {
            return Err("field-count limit exceeded".into());
        }
        let (f, ww) = w.field()?;
        if f == 1 && ww == 2 {
            v.name = string(&mut w, l)?
        } else if f == 2 && ww == 2 {
            v.dimensions = Some(parse_type(w.bytes(l.max_string_bytes)?, l, c, d + 1)?)
        } else {
            w.skip(ww)?
        }
    }
    Ok(v)
}
fn parse_type(b: &[u8], l: &Limits, c: &mut usize, d: usize) -> Result<Vec<Option<i64>>, String> {
    let mut outer = fields(b, l, c, d)?;
    while outer.p < outer.b.len() {
        *c += 1;
        if *c > l.max_fields {
            return Err("field-count limit exceeded".into());
        }
        let (field, wire) = outer.field()?;
        if field == 1 && wire == 2 {
            return parse_tensor_shape(outer.bytes(l.max_string_bytes)?, l, c, d + 1);
        }
        outer.skip(wire)?;
    }
    Ok(Vec::new())
}
fn parse_tensor_shape(
    b: &[u8],
    l: &Limits,
    c: &mut usize,
    d: usize,
) -> Result<Vec<Option<i64>>, String> {
    let mut w = fields(b, l, c, d)?;
    let mut dims = Vec::new();
    while w.p < w.b.len() {
        *c += 1;
        if *c > l.max_fields {
            return Err("field-count limit exceeded".into());
        }
        let (f, ww) = w.field()?;
        if f == 2 && ww == 2 {
            let x = w.bytes(l.max_string_bytes)?;
            let mut q = fields(x, l, c, d + 1)?;
            while q.p < q.b.len() {
                *c += 1;
                if *c > l.max_fields {
                    return Err("field-count limit exceeded".into());
                }
                let (ff, ww2) = q.field()?;
                if ff == 1 && ww2 == 2 {
                    let dim = q.bytes(l.max_string_bytes)?;
                    let mut z = fields(dim, l, c, d + 1)?;
                    let (mut value, mut symbolic) = (None, false);
                    while z.p < z.b.len() {
                        *c += 1;
                        if *c > l.max_fields {
                            return Err("field-count limit exceeded".into());
                        }
                        let (fff, www) = z.field()?;
                        match (fff, www) {
                            (1, 0) => value = Some(z.varint()? as i64),
                            (2, 2) => {
                                symbolic = true;
                                let _ = string(&mut z, l)?;
                            }
                            _ => z.skip(www)?,
                        }
                    }
                    if let Some(n) = value {
                        if n < 0 {
                            return Err("negative tensor dimension".into());
                        }
                    }
                    dims.push(if symbolic { None } else { value })
                } else {
                    q.skip(ww2)?
                }
            }
        } else {
            w.skip(ww)?
        }
    }
    Ok(dims)
}
fn parse_node(b: &[u8], l: &Limits, c: &mut usize, d: usize) -> Result<NodeInfo, String> {
    let mut w = fields(b, l, c, d)?;
    let mut n = NodeInfo::default();
    while w.p < w.b.len() {
        *c += 1;
        if *c > l.max_fields {
            return Err("field-count limit exceeded".into());
        }
        let (f, ww) = w.field()?;
        match (f, ww) {
            (1, 2) => n.inputs.push(string(&mut w, l)?),
            (2, 2) => n.outputs.push(string(&mut w, l)?),
            (3, 2) => n.name = string(&mut w, l)?,
            (4, 2) => n.op_type = string(&mut w, l)?,
            (7, 2) => n.domain = string(&mut w, l)?,
            _ => w.skip(ww)?,
        }
    }
    Ok(n)
}
fn parse_graph(b: &[u8], g: &mut Graph, l: &Limits, c: &mut usize, d: usize) -> Result<(), String> {
    let mut w = fields(b, l, c, d)?;
    while w.p < w.b.len() {
        *c += 1;
        if *c > l.max_fields {
            return Err("field-count limit exceeded".into());
        }
        let (f, ww) = w.field()?;
        match (f, ww) {
            (1, 2) => g
                .nodes
                .push(parse_node(w.bytes(l.max_string_bytes)?, l, c, d + 1)?),
            (5, 2) => {
                let t = parse_tensor(w.bytes(l.max_string_bytes)?, l, c, d + 1)?;
                g.tensors.push(InitializerInfo {
                    name: t.name,
                    data_type: t.ty,
                    dimensions: t.dims,
                    external_data: t.external,
                })
            }
            (11, 2) => g.inputs.push(parse_value(
                w.bytes(l.max_string_bytes)?,
                "input",
                l,
                c,
                d + 1,
            )?),
            (12, 2) => g.outputs.push(parse_value(
                w.bytes(l.max_string_bytes)?,
                "output",
                l,
                c,
                d + 1,
            )?),
            (13, 2) => g.values.push(parse_value(
                w.bytes(l.max_string_bytes)?,
                "value_info",
                l,
                c,
                d + 1,
            )?),
            _ => w.skip(ww)?,
        }
    }
    Ok(())
}
fn parse_opset(b: &[u8], l: &Limits, c: &mut usize) -> Result<(String, i64), String> {
    let mut w = fields(b, l, c, 1)?;
    let (mut domain, mut ver) = (String::new(), 0);
    while w.p < w.b.len() {
        *c += 1;
        if *c > l.max_fields {
            return Err("field-count limit exceeded".into());
        }
        let (f, ww) = w.field()?;
        match (f, ww) {
            (1, 2) => domain = string(&mut w, l)?,
            (2, 0) => ver = w.varint()? as i64,
            _ => w.skip(ww)?,
        }
    }
    Ok((domain, ver))
}
pub fn inspect<R: Read + Seek>(mut input: R, l: &Limits) -> Result<Report, String> {
    let len = input.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    if len > l.max_bytes {
        return Err("model byte limit exceeded".into());
    }
    input.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut b = Vec::with_capacity(len as usize);
    input
        .take(l.max_bytes.saturating_add(1))
        .read_to_end(&mut b)
        .map_err(|e| e.to_string())?;
    if b.len() as u64 > l.max_bytes {
        return Err("model byte limit exceeded".into());
    }
    let mut w = Wire { b: &b, p: 0 };
    let (mut g, mut opsets, mut count) = (Graph::default(), BTreeMap::new(), 0usize);
    while w.p < w.b.len() {
        count += 1;
        if count > l.max_fields {
            return Err("field-count limit exceeded".into());
        }
        let (f, ww) = w.field()?;
        match (f, ww) {
            (7, 2) => parse_graph(w.bytes(l.max_bytes as usize)?, &mut g, l, &mut count, 1)?,
            (8, 2) => {
                let (x, v) = parse_opset(w.bytes(l.max_string_bytes)?, l, &mut count)?;
                opsets.insert(x, v);
            }
            _ => w.skip(ww)?,
        }
    }
    Ok(build(g, opsets, l.max_diagnostics))
}
fn diagnostic(
    ds: &mut Vec<Diagnostic>,
    limit: usize,
    code: &str,
    path: String,
    msg: String,
    truncated: &mut bool,
) {
    if ds.len() < limit {
        ds.push(Diagnostic {
            code: code.into(),
            path,
            message: msg,
        })
    } else {
        *truncated = true
    }
}
fn build(g: Graph, opsets: BTreeMap<String, i64>, limit: usize) -> Report {
    let (mut ds, mut trunc) = (Vec::new(), false);
    let mut operators = BTreeMap::new();
    let (mut defs, mut used) = (BTreeSet::new(), Vec::new());
    let (nodes, mut tensor_summary) = (g.nodes, TensorSummary::default());
    for (n, node) in nodes.iter().enumerate() {
        *operators.entry(node.op_type.clone()).or_insert(0) += 1;
        if !node.name.is_empty() && !defs.insert(format!("node:{}", node.name)) {
            diagnostic(
                &mut ds,
                limit,
                "duplicate_node_name",
                format!("nodes[{n}].name"),
                node.name.clone(),
                &mut trunc,
            )
        }
        for o in &node.outputs {
            if !o.is_empty() && !defs.insert(format!("value:{o}")) {
                diagnostic(
                    &mut ds,
                    limit,
                    "duplicate_value_name",
                    format!("nodes[{n}].outputs"),
                    o.clone(),
                    &mut trunc,
                )
            }
        }
        for i in &node.inputs {
            if !i.is_empty() {
                used.push((n, i.clone()))
            }
        }
    }
    let (mut inputs, outputs, values) = (g.inputs, g.outputs, g.values);
    for v in inputs.iter().chain(outputs.iter()).chain(values.iter()) {
        if !v.name.is_empty() && !defs.insert(format!("value:{}", v.name)) {
            diagnostic(
                &mut ds,
                limit,
                "duplicate_value_name",
                format!("{}.name", v.role),
                v.name.clone(),
                &mut trunc,
            )
        }
    }
    let initializers = g.tensors;
    for t in &initializers {
        if !t.name.is_empty() && !defs.insert(format!("value:{}", t.name)) {
            diagnostic(
                &mut ds,
                limit,
                "duplicate_value_name",
                "initializers.name".into(),
                t.name.clone(),
                &mut trunc,
            )
        }
        tensor_summary.initializers += 1;
        if !t.external_data.is_empty() {
            tensor_summary.external_initializers += 1;
            diagnostic(
                &mut ds,
                limit,
                "external_tensor_data",
                format!("initializers.{}", t.name),
                format!("external locations: {}", t.external_data.join(",")),
                &mut trunc,
            )
        }
        let elems = t.dimensions.iter().try_fold(1u64, |a, d| {
            u64::try_from(*d).ok().and_then(|x| a.checked_mul(x))
        });
        if let Some(x) = elems {
            tensor_summary.known_elements = tensor_summary.known_elements.saturating_add(x)
        }
    }
    for (n, name) in used {
        if !defs.contains(&format!("value:{name}")) {
            diagnostic(
                &mut ds,
                limit,
                "unresolved_input",
                format!("nodes[{n}].inputs"),
                name,
                &mut trunc,
            )
        }
    }
    for v in inputs.iter().chain(outputs.iter()).chain(values.iter()) {
        if v.dimensions
            .as_ref()
            .is_some_and(|d| d.iter().any(|x| x.is_some_and(|n| n < 0)))
        {
            diagnostic(
                &mut ds,
                limit,
                "malformed_dimension",
                format!("{}.{}", v.role, v.name),
                "negative dimension".into(),
                &mut trunc,
            )
        }
    }
    inputs.extend(outputs);
    inputs.extend(values);
    let valid = ds
        .iter()
        .all(|d| d.code != "unresolved_input" && d.code != "malformed_dimension");
    Report {
        valid,
        nodes,
        values: inputs,
        initializers,
        opsets,
        operators,
        tensor_summary,
        diagnostics: ds,
        diagnostics_truncated: trunc,
    }
}
