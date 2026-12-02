use memmap2::MmapOptions;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct Limits {
    pub file_bytes: u64,
    pub nesting: usize,
    pub tensor_metadata_bytes: usize,
    pub tensor_bytes: u64,
    pub nodes: usize,
    pub values: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            file_bytes: 256 * 1024 * 1024,
            nesting: 64,
            tensor_metadata_bytes: 16 * 1024 * 1024,
            tensor_bytes: 1 << 40,
            nodes: 1_000_000,
            values: 4_000_000,
        }
    }
}

#[derive(Debug, Serialize, Clone)]
pub struct Diagnostic {
    pub code: String,
    pub path: String,
    pub message: String,
}
#[derive(Debug, Serialize, Default)]
pub struct Summary {
    pub nodes: usize,
    pub operators: BTreeMap<String, usize>,
    pub parameters: u64,
    pub external_data: Vec<String>,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub valid: bool,
    pub summary: Summary,
    pub connectivity: Vec<ValueConnection>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Debug, Serialize)]
pub struct ValueConnection {
    pub name: String,
    pub dimensions: Option<Vec<Option<i64>>>,
    pub initializer: bool,
    pub graph_input: bool,
    pub graph_output: bool,
    pub producer: Option<String>,
    pub consumers: Vec<String>,
}

#[derive(Default)]
struct Tensor {
    name: String,
    dims: Vec<i64>,
    data_type: i64,
    external: Vec<String>,
}
#[derive(Default)]
struct ValueInfo {
    name: String,
    dims: Option<Vec<Option<i64>>>,
}
#[derive(Default)]
struct Node {
    name: String,
    op: String,
    domain: String,
    inputs: Vec<String>,
    outputs: Vec<String>,
}
#[derive(Default)]
struct Graph {
    nodes: Vec<Node>,
    inputs: Vec<ValueInfo>,
    outputs: Vec<ValueInfo>,
    values: Vec<ValueInfo>,
    initializers: Vec<Tensor>,
}
#[derive(Default)]
struct Model {
    graph: Graph,
    opsets: HashMap<String, i64>,
}

struct Wire<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> Wire<'a> {
    fn varint(&mut self) -> Result<u64, String> {
        let mut v = 0u64;
        for shift in (0..70).step_by(7) {
            let b = *self.bytes.get(self.pos).ok_or("truncated varint")?;
            self.pos += 1;
            if shift == 63 && b > 1 {
                return Err("varint overflow".into());
            }
            v |= ((b & 127) as u64) << shift;
            if b < 128 {
                return Ok(v);
            }
        }
        Err("varint overflow".into())
    }
    fn field(&mut self) -> Result<(u32, u8), String> {
        let k = self.varint()?;
        let n = (k >> 3) as u32;
        let w = (k & 7) as u8;
        if n == 0 {
            return Err("invalid field number".into());
        }
        Ok((n, w))
    }
    fn bytes(&mut self, limit: usize) -> Result<&'a [u8], String> {
        let n = usize::try_from(self.varint()?).map_err(|_| "length overflow")?;
        if n > limit {
            return Err("length exceeds parser limit".into());
        }
        let end = self.pos.checked_add(n).ok_or("length overflow")?;
        let out = self
            .bytes
            .get(self.pos..end)
            .ok_or("truncated length-delimited field")?;
        self.pos = end;
        Ok(out)
    }
    fn skip(&mut self, w: u8) -> Result<(), String> {
        match w {
            0 => {
                self.varint()?;
            }
            1 => self.pos = self.pos.checked_add(8).ok_or("offset overflow")?,
            2 => {
                let n = usize::try_from(self.varint()?).map_err(|_| "length overflow")?;
                self.pos = self.pos.checked_add(n).ok_or("offset overflow")?;
            }
            5 => self.pos = self.pos.checked_add(4).ok_or("offset overflow")?,
            _ => return Err("unsupported protobuf wire type".into()),
        }
        if self.pos > self.bytes.len() {
            return Err("truncated protobuf field".into());
        }
        Ok(())
    }
}
fn s(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}
fn packed_i64(b: &[u8]) -> Result<Vec<i64>, String> {
    let mut w = Wire { bytes: b, pos: 0 };
    let mut v = Vec::new();
    while w.pos < b.len() {
        v.push(w.varint()? as i64);
    }
    Ok(v)
}

fn parse_tensor(b: &[u8], lim: &Limits) -> Result<Tensor, String> {
    let mut w = Wire { bytes: b, pos: 0 };
    let mut t = Tensor::default();
    while w.pos < b.len() {
        let (f, wire) = w.field()?;
        match f {
            1 => {
                if wire == 2 {
                    t.dims = packed_i64(w.bytes(lim.tensor_metadata_bytes)?)?
                } else if wire == 0 {
                    t.dims.push(w.varint()? as i64)
                } else {
                    return Err("bad tensor dims wire type".into());
                }
            }
            2 => t.data_type = w.varint()? as i64,
            8 => t.name = s(w.bytes(lim.tensor_metadata_bytes)?),
            9 => {
                let n = usize::try_from(w.varint()?).map_err(|_| "tensor length overflow")?;
                if n as u64 > lim.tensor_bytes {
                    return Err("tensor byte limit exceeded".into());
                }
                let end = w.pos.checked_add(n).ok_or("tensor offset overflow")?;
                if end > w.bytes.len() {
                    return Err("truncated tensor payload".into());
                }
                // Advance over raw_data without touching or allocating its bytes.
                w.pos = end;
            }
            13 => {
                let mut x = Wire {
                    bytes: w.bytes(lim.tensor_metadata_bytes)?,
                    pos: 0,
                };
                let (mut key, mut value) = (String::new(), String::new());
                while x.pos < x.bytes.len() {
                    let (ff, ww) = x.field()?;
                    if ff == 1 {
                        key = s(x.bytes(lim.tensor_metadata_bytes)?)
                    } else if ff == 2 {
                        value = s(x.bytes(lim.tensor_metadata_bytes)?)
                    } else {
                        x.skip(ww)?
                    }
                }
                if key == "location" {
                    t.external.push(value)
                }
            }
            _ => w.skip(wire)?,
        }
    }
    Ok(t)
}
fn parse_shape(b: &[u8], lim: &Limits) -> Result<Vec<Option<i64>>, String> {
    let mut w = Wire { bytes: b, pos: 0 };
    let mut d = Vec::new();
    while w.pos < b.len() {
        let (f, ww) = w.field()?;
        if f == 1 {
            let mut x = Wire {
                bytes: w.bytes(lim.tensor_metadata_bytes)?,
                pos: 0,
            };
            let (mut val, mut symbolic) = (None, false);
            while x.pos < x.bytes.len() {
                let (ff, ww2) = x.field()?;
                if ff == 1 {
                    val = Some(x.varint()? as i64)
                } else if ff == 2 {
                    symbolic = true;
                    x.bytes(lim.tensor_metadata_bytes)?;
                } else {
                    x.skip(ww2)?
                }
            }
            d.push(if symbolic { None } else { val });
        } else {
            w.skip(ww)?
        }
    }
    Ok(d)
}
fn parse_type(b: &[u8], lim: &Limits) -> Result<Option<Vec<Option<i64>>>, String> {
    let mut w = Wire { bytes: b, pos: 0 };
    let mut dims = None;
    while w.pos < b.len() {
        let (f, ww) = w.field()?;
        if f == 1 {
            let mut t = Wire {
                bytes: w.bytes(lim.tensor_metadata_bytes)?,
                pos: 0,
            };
            while t.pos < t.bytes.len() {
                let (ff, tw) = t.field()?;
                if ff == 2 {
                    dims = Some(parse_shape(t.bytes(lim.tensor_metadata_bytes)?, lim)?)
                } else {
                    t.skip(tw)?
                }
            }
        } else {
            w.skip(ww)?
        }
    }
    Ok(dims)
}
fn parse_value(b: &[u8], lim: &Limits) -> Result<ValueInfo, String> {
    let mut w = Wire { bytes: b, pos: 0 };
    let mut v = ValueInfo::default();
    while w.pos < b.len() {
        let (f, ww) = w.field()?;
        if f == 1 {
            v.name = s(w.bytes(lim.tensor_metadata_bytes)?)
        } else if f == 2 {
            v.dims = parse_type(w.bytes(lim.tensor_metadata_bytes)?, lim)?
        } else {
            w.skip(ww)?
        }
    }
    Ok(v)
}
fn parse_node(b: &[u8], lim: &Limits) -> Result<Node, String> {
    let mut w = Wire { bytes: b, pos: 0 };
    let mut n = Node::default();
    while w.pos < b.len() {
        let (f, ww) = w.field()?;
        match f {
            1 => n.inputs.push(s(w.bytes(lim.tensor_metadata_bytes)?)),
            2 => n.outputs.push(s(w.bytes(lim.tensor_metadata_bytes)?)),
            3 => n.name = s(w.bytes(lim.tensor_metadata_bytes)?),
            4 => n.op = s(w.bytes(lim.tensor_metadata_bytes)?),
            7 => n.domain = s(w.bytes(lim.tensor_metadata_bytes)?),
            _ => w.skip(ww)?,
        }
    }
    Ok(n)
}
fn parse_graph(b: &[u8], lim: &Limits, depth: usize) -> Result<Graph, String> {
    if depth > lim.nesting {
        return Err("nesting limit exceeded".into());
    }
    let mut w = Wire { bytes: b, pos: 0 };
    let mut g = Graph::default();
    while w.pos < b.len() {
        let (f, ww) = w.field()?;
        match f {
            1 => g
                .nodes
                .push(parse_node(w.bytes(lim.tensor_metadata_bytes)?, lim)?),
            5 => {
                let tensor_field_limit = lim
                    .tensor_bytes
                    .saturating_add(lim.tensor_metadata_bytes as u64)
                    .min(usize::MAX as u64) as usize;
                g.initializers
                    .push(parse_tensor(w.bytes(tensor_field_limit)?, lim)?);
            }
            11 => g
                .inputs
                .push(parse_value(w.bytes(lim.tensor_metadata_bytes)?, lim)?),
            12 => g
                .outputs
                .push(parse_value(w.bytes(lim.tensor_metadata_bytes)?, lim)?),
            13 => g
                .values
                .push(parse_value(w.bytes(lim.tensor_metadata_bytes)?, lim)?),
            _ => w.skip(ww)?,
        }
        if g.nodes.len() > lim.nodes {
            return Err("node limit exceeded".into());
        }
        if g.inputs.len() + g.outputs.len() + g.values.len() + g.initializers.len() > lim.values {
            return Err("value limit exceeded".into());
        }
    }
    Ok(g)
}
fn parse_opset(b: &[u8], lim: &Limits) -> Result<(String, i64), String> {
    let mut w = Wire { bytes: b, pos: 0 };
    let (mut domain, mut version) = (String::new(), 0);
    while w.pos < b.len() {
        let (f, ww) = w.field()?;
        match f {
            1 => domain = s(w.bytes(lim.tensor_metadata_bytes)?),
            2 => version = w.varint()? as i64,
            _ => w.skip(ww)?,
        }
    }
    Ok((domain, version))
}
fn operator_since(domain: &str, op: &str) -> Option<i64> {
    // Latest schema introduction versions for the common ONNX operator set.
    // Values track ONNX OpSchema::since_version; aliases use the default domain.
    let version = match (domain, op) {
        (
            "",
            "Identity" | "Relu" | "Sigmoid" | "Tanh" | "Add" | "Sub" | "Mul" | "Div" | "MatMul"
            | "Gemm" | "Conv" | "MaxPool" | "AveragePool" | "Flatten" | "Reshape" | "Transpose"
            | "Concat" | "Softmax" | "Shape" | "Gather" | "Cast" | "Squeeze" | "Unsqueeze"
            | "Slice" | "ReduceMean" | "BatchNormalization",
        ) => 1,
        ("", "If" | "Loop" | "Scan") => 1,
        ("", "BitShift") => 11,
        _ => return None,
    };
    Some(version)
}
pub fn audit_bytes(bytes: &[u8], limits: &Limits) -> Report {
    let mut diags = Vec::new();
    if bytes.len() as u64 > limits.file_bytes {
        return Report {
            valid: false,
            summary: Summary::default(),
            connectivity: Vec::new(),
            diagnostics: vec![Diagnostic {
                code: "E_FILE_LIMIT".into(),
                path: "model".into(),
                message: "file size limit exceeded".into(),
            }],
        };
    }
    let parsed = (|| -> Result<Model, String> {
        let mut w = Wire { bytes, pos: 0 };
        let mut model = Model::default();
        while w.pos < bytes.len() {
            let (f, ww) = w.field()?;
            if f == 7 {
                model.graph = parse_graph(
                    w.bytes(limits.file_bytes.min(usize::MAX as u64) as usize)?,
                    limits,
                    0,
                )?;
            } else if f == 8 {
                let (domain, version) =
                    parse_opset(w.bytes(limits.tensor_metadata_bytes)?, limits)?;
                model.opsets.insert(domain, version);
            } else {
                w.skip(ww)?
            }
        }
        Ok(model)
    })();
    let model = match parsed {
        Ok(g) => g,
        Err(e) => {
            return Report {
                valid: false,
                summary: Summary::default(),
                connectivity: Vec::new(),
                diagnostics: vec![Diagnostic {
                    code: "E_PROTOBUF".into(),
                    path: "model".into(),
                    message: e,
                }],
            }
        }
    };
    let g = model.graph;
    let opsets = model.opsets;
    let mut summary = Summary {
        nodes: g.nodes.len(),
        ..Summary::default()
    };
    let mut produced = HashSet::new();
    let mut available = HashSet::new();
    let mut seen_nodes = HashSet::new();
    let mut topo = HashSet::new();
    let mut shapes: HashMap<String, Vec<Option<i64>>> = HashMap::new();
    for (i, t) in g.initializers.iter().enumerate() {
        let path = format!("graph.initializer[{i}]");
        if t.name.is_empty() {
            diags.push(diag("E_NAME_EMPTY", &path, "initializer name is empty"));
            continue;
        }
        if !available.insert(t.name.clone()) {
            diags.push(diag("E_DUP_VALUE", &path, "duplicate value name"));
        }
        produced.insert(t.name.clone());
        if t.dims.iter().any(|&x| x < 0) {
            diags.push(diag("E_SHAPE", &path, "initializer dimension is negative"))
        } else {
            let count = t
                .dims
                .iter()
                .try_fold(1u64, |a, &d| a.checked_mul(d as u64));
            if let Some(c) = count {
                summary.parameters = summary.parameters.saturating_add(c)
            } else {
                diags.push(diag(
                    "E_SHAPE",
                    &path,
                    "initializer element count overflows",
                ))
            }
        }
        for loc in &t.external {
            summary.external_data.push(format!("{}:{}", t.name, loc));
        }
        shapes.insert(t.name.clone(), t.dims.iter().map(|&d| Some(d)).collect());
    }
    for (i, v) in g
        .inputs
        .iter()
        .chain(g.outputs.iter())
        .chain(g.values.iter())
        .enumerate()
    {
        if v.name.is_empty() {
            continue;
        }
        if let Some(d) = &v.dims {
            if let Some(prev) = shapes.get(&v.name) {
                if prev.len() != d.len()
                    || prev
                        .iter()
                        .zip(d)
                        .any(|(a, b)| a.is_some() && b.is_some() && a != b)
                {
                    diags.push(diag(
                        "E_SHAPE_MISMATCH",
                        &format!("graph.value[{i}]"),
                        "inconsistent tensor shape metadata",
                    ));
                }
            } else {
                shapes.insert(v.name.clone(), d.clone());
            }
        }
    }
    for (i, v) in g.inputs.iter().enumerate() {
        if v.name.is_empty() {
            diags.push(diag(
                "E_NAME_EMPTY",
                &format!("graph.input[{i}]"),
                "input name is empty",
            ))
        } else if !available.insert(v.name.clone()) {
            diags.push(diag(
                "E_DUP_VALUE",
                &format!("graph.input[{i}]"),
                "duplicate value name",
            ))
        }
    }
    for (i, n) in g.nodes.iter().enumerate() {
        for output in &n.outputs {
            if !output.is_empty() && !produced.insert(output.clone()) {
                diags.push(diag(
                    "E_DUP_VALUE",
                    &format!("graph.node[{i}]({})", n.name),
                    &format!("duplicate producer for value {output:?}"),
                ));
            }
        }
    }
    for (i, n) in g.nodes.iter().enumerate() {
        let path = if n.name.is_empty() {
            format!("graph.node[{i}]({})", n.op)
        } else {
            format!("graph.node[{i}]({})", n.name)
        };
        *summary.operators.entry(n.op.clone()).or_default() += 1;
        if !n.name.is_empty() && !seen_nodes.insert(n.name.clone()) {
            diags.push(diag("E_DUP_NODE", &path, "duplicate node name"))
        }
        if n.op.is_empty() {
            diags.push(diag("E_OP", &path, "operator type is empty"))
        }
        let imported = opsets.get(&n.domain).copied();
        match (imported, operator_since(&n.domain, &n.op)) {
            (_, None) => diags.push(diag(
                "E_OP_UNKNOWN",
                &path,
                "operator is not present in the known ONNX schemas",
            )),
            (None, Some(_)) => diags.push(diag(
                "E_OPSET_MISSING",
                &path,
                "operator domain has no opset import",
            )),
            (Some(v), Some(since)) if v < since => diags.push(diag(
                "E_OPSET_UNSUPPORTED",
                &path,
                "operator is unsupported by the imported opset version",
            )),
            _ => {}
        }
        for input in &n.inputs {
            if input.is_empty() {
                continue;
            }
            if !available.contains(input) {
                diags.push(diag(
                    if produced.contains(input) {
                        "E_TOPOLOGY"
                    } else {
                        "E_DANGLING"
                    },
                    &path,
                    &format!("input value {input:?} is unavailable"),
                ))
            }
        }
        if shape_conflict(n, &shapes) {
            diags.push(diag(
                "E_SHAPE_MISMATCH",
                &path,
                "operator input dimensions are statically incompatible",
            ));
        }
        let inferred = infer_shape(n, &shapes);
        for out in &n.outputs {
            if !out.is_empty() {
                available.insert(out.clone());
                topo.insert(out.clone());
                if let Some(shape) = &inferred {
                    if let Some(declared) = shapes.get(out) {
                        if !compatible_shape(declared, shape) {
                            diags.push(diag(
                                "E_SHAPE_MISMATCH",
                                &path,
                                &format!("inferred output shape contradicts metadata for {out:?}"),
                            ));
                        }
                    } else {
                        shapes.insert(out.clone(), shape.clone());
                    }
                }
            }
        }
    }
    for (i, v) in g.outputs.iter().enumerate() {
        if !available.contains(&v.name) {
            diags.push(diag(
                "E_DANGLING",
                &format!("graph.output[{i}]"),
                "graph output has no producer or input",
            ))
        }
    }
    let init_names: HashSet<_> = g.initializers.iter().map(|t| t.name.as_str()).collect();
    let used: HashSet<_> = g
        .nodes
        .iter()
        .flat_map(|n| n.inputs.iter().map(String::as_str))
        .collect();
    for (i, t) in g.initializers.iter().enumerate() {
        if !used.contains(t.name.as_str()) {
            diags.push(diag(
                "W_UNUSED_INITIALIZER",
                &format!("graph.initializer[{i}]"),
                "initializer is not used by any node",
            ))
        }
    }
    let _ = (topo, init_names);
    summary.external_data.sort();
    let mut connections: BTreeMap<String, ValueConnection> = BTreeMap::new();
    for tensor in &g.initializers {
        connections
            .entry(tensor.name.clone())
            .or_insert_with(|| ValueConnection {
                name: tensor.name.clone(),
                dimensions: shapes.get(&tensor.name).cloned(),
                initializer: true,
                graph_input: false,
                graph_output: false,
                producer: None,
                consumers: Vec::new(),
            })
            .initializer = true;
    }
    for value in &g.inputs {
        let item = connections
            .entry(value.name.clone())
            .or_insert_with(|| ValueConnection {
                name: value.name.clone(),
                dimensions: shapes.get(&value.name).cloned(),
                initializer: false,
                graph_input: false,
                graph_output: false,
                producer: None,
                consumers: Vec::new(),
            });
        item.graph_input = true;
    }
    for value in &g.outputs {
        let item = connections
            .entry(value.name.clone())
            .or_insert_with(|| ValueConnection {
                name: value.name.clone(),
                dimensions: shapes.get(&value.name).cloned(),
                initializer: false,
                graph_input: false,
                graph_output: false,
                producer: None,
                consumers: Vec::new(),
            });
        item.graph_output = true;
    }
    for value in &g.values {
        connections
            .entry(value.name.clone())
            .or_insert_with(|| ValueConnection {
                name: value.name.clone(),
                dimensions: shapes.get(&value.name).cloned(),
                initializer: false,
                graph_input: false,
                graph_output: false,
                producer: None,
                consumers: Vec::new(),
            });
    }
    for (index, node) in g.nodes.iter().enumerate() {
        let node_name = if node.name.is_empty() {
            format!("node[{index}]({})", node.op)
        } else {
            node.name.clone()
        };
        for output in &node.outputs {
            if output.is_empty() {
                continue;
            }
            let item = connections
                .entry(output.clone())
                .or_insert_with(|| ValueConnection {
                    name: output.clone(),
                    dimensions: shapes.get(output).cloned(),
                    initializer: false,
                    graph_input: false,
                    graph_output: false,
                    producer: None,
                    consumers: Vec::new(),
                });
            item.producer.get_or_insert_with(|| node_name.clone());
        }
        for input in &node.inputs {
            if input.is_empty() {
                continue;
            }
            let item = connections
                .entry(input.clone())
                .or_insert_with(|| ValueConnection {
                    name: input.clone(),
                    dimensions: shapes.get(input).cloned(),
                    initializer: false,
                    graph_input: false,
                    graph_output: false,
                    producer: None,
                    consumers: Vec::new(),
                });
            item.consumers.push(node_name.clone());
        }
    }
    Report {
        valid: !diags.iter().any(|d| d.code.starts_with('E')),
        summary,
        connectivity: connections.into_values().collect(),
        diagnostics: diags,
    }
}
fn diag(code: &str, path: &str, message: &str) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        path: path.into(),
        message: message.into(),
    }
}
fn compatible_shape(a: &[Option<i64>], b: &[Option<i64>]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.is_none() || y.is_none() || x == y)
}
fn broadcast_shape(a: &[Option<i64>], b: &[Option<i64>]) -> Option<Vec<Option<i64>>> {
    let rank = a.len().max(b.len());
    let mut output = Vec::with_capacity(rank);
    for offset in 0..rank {
        let left = a
            .len()
            .checked_sub(offset + 1)
            .and_then(|index| a.get(index))
            .copied()
            .unwrap_or(Some(1));
        let right = b
            .len()
            .checked_sub(offset + 1)
            .and_then(|index| b.get(index))
            .copied()
            .unwrap_or(Some(1));
        let dim = if left == right {
            left
        } else if left == Some(1) {
            right
        } else if right == Some(1) {
            left
        } else if left.is_none() || right.is_none() {
            None
        } else {
            return None;
        };
        output.push(dim);
    }
    output.reverse();
    Some(output)
}
fn infer_shape(n: &Node, shapes: &HashMap<String, Vec<Option<i64>>>) -> Option<Vec<Option<i64>>> {
    let first = n.inputs.first().and_then(|input| shapes.get(input));
    match n.op.as_str() {
        "Identity" | "Relu" | "Sigmoid" | "Tanh" | "Cast" => first.cloned(),
        "Add" | "Sub" | "Mul" | "Div" => broadcast_shape(first?, shapes.get(n.inputs.get(1)?)?),
        "MatMul" => {
            let a = first?;
            let b = shapes.get(n.inputs.get(1)?)?;
            if a.len() < 2 || b.len() < 2 {
                return None;
            }
            if let (Some(left), Some(right)) = (a.last().copied().flatten(), b[b.len() - 2]) {
                if left != right {
                    return None;
                }
            }
            let mut output = broadcast_shape(&a[..a.len() - 2], &b[..b.len() - 2])?;
            output.push(a[a.len() - 2]);
            output.push(*b.last()?);
            Some(output)
        }
        "Transpose" => first.map(|shape| shape.iter().rev().copied().collect()),
        _ => None,
    }
}
fn shape_conflict(n: &Node, shapes: &HashMap<String, Vec<Option<i64>>>) -> bool {
    let Some(a) = n.inputs.first().and_then(|name| shapes.get(name)) else {
        return false;
    };
    let Some(b) = n.inputs.get(1).and_then(|name| shapes.get(name)) else {
        return false;
    };
    match n.op.as_str() {
        "Add" | "Sub" | "Mul" | "Div" => broadcast_shape(a, b).is_none(),
        "MatMul" if a.len() >= 2 && b.len() >= 2 => {
            matches!((a.last().copied().flatten(), b[b.len() - 2]), (Some(x), Some(y)) if x != y)
        }
        _ => false,
    }
}
pub fn audit_file(path: impl AsRef<Path>, limits: &Limits) -> io::Result<Report> {
    let f = File::open(path)?;
    let size = f.metadata()?.len();
    if size > limits.file_bytes {
        return Ok(Report {
            valid: false,
            summary: Summary::default(),
            connectivity: Vec::new(),
            diagnostics: vec![diag("E_FILE_LIMIT", "model", "file size limit exceeded")],
        });
    }
    let len = usize::try_from(size).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "model size does not fit memory address space",
        )
    })?;
    if len == 0 {
        return Ok(audit_bytes(&[], limits));
    }
    // The explicit file-size check bounds the mapping. The parser advances over
    // TensorProto.raw_data by offsets and never reads those mapped pages.
    let mapping = unsafe { MmapOptions::new().len(len).map(&f)? };
    Ok(audit_bytes(&mapping, limits))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn field(number: u8, payload: &[u8], out: &mut Vec<u8>) {
        out.push((number << 3) | 2);
        out.push(payload.len() as u8);
        out.extend_from_slice(payload);
    }
    fn node(input: &str, output: &str, name: &str, out: &mut Vec<u8>) {
        let mut n = Vec::new();
        field(1, input.as_bytes(), &mut n);
        field(2, output.as_bytes(), &mut n);
        field(3, name.as_bytes(), &mut n);
        field(4, b"Identity", &mut n);
        field(1, &n, out);
    }
    fn model(out_of_order: bool) -> Vec<u8> {
        let mut graph = Vec::new();
        let mut input = Vec::new();
        field(1, b"x", &mut input);
        field(11, &input, &mut graph);
        if out_of_order {
            node("later", "early", "first", &mut graph);
            node("x", "later", "second", &mut graph);
        } else {
            node("x", "later", "first", &mut graph);
            node("later", "early", "second", &mut graph);
        }
        let mut model = Vec::new();
        field(7, &graph, &mut model);
        let opset = vec![16, 13]; // OperatorSetIdProto.version, varint field 2
        field(8, &opset, &mut model);
        model
    }
    #[test]
    fn audits_valid_and_out_of_order_graphs_deterministically() {
        let valid = audit_bytes(&model(false), &Limits::default());
        assert!(valid.valid);
        let bad = model(true);
        let first = audit_bytes(&bad, &Limits::default());
        let second = audit_bytes(&bad, &Limits::default());
        assert_eq!(
            serde_json::to_string(&first).unwrap(),
            serde_json::to_string(&second).unwrap()
        );
        assert!(first.diagnostics.iter().any(|d| d.code == "E_TOPOLOGY"));
    }
    #[test]
    fn enforces_file_bound_before_parsing() {
        let limits = Limits {
            file_bytes: 1,
            ..Limits::default()
        };
        let report = audit_bytes(&model(false), &limits);
        assert_eq!(report.diagnostics[0].code, "E_FILE_LIMIT");
    }

    #[test]
    fn enforces_node_and_nested_field_metadata_bounds() {
        let node_limited = Limits {
            nodes: 1,
            ..Limits::default()
        };
        let report = audit_bytes(&model(false), &node_limited);
        assert_eq!(report.diagnostics[0].code, "E_PROTOBUF");
        assert!(report.diagnostics[0].message.contains("node limit"));

        let metadata_limited = Limits {
            tensor_metadata_bytes: 1,
            ..Limits::default()
        };
        let report = audit_bytes(&model(false), &metadata_limited);
        assert_eq!(report.diagnostics[0].code, "E_PROTOBUF");
        assert!(report.diagnostics[0].message.contains("parser limit"));
    }
    #[test]
    fn tensor_payload_limit_is_independent_of_metadata_limit() {
        let mut tensor = Vec::new();
        field(9, &[1, 2, 3, 4], &mut tensor);
        let limits = Limits {
            tensor_bytes: 3,
            ..Limits::default()
        };
        assert!(parse_tensor(&tensor, &limits)
            .err()
            .unwrap()
            .contains("tensor byte limit"));
        let limits = Limits {
            tensor_bytes: 4,
            tensor_metadata_bytes: 1,
            ..Limits::default()
        };
        assert!(parse_tensor(&tensor, &limits).is_ok());
    }
    fn varint(mut value: u64, out: &mut Vec<u8>) {
        while value >= 128 {
            out.push((value as u8) | 128);
            value >>= 7;
        }
        out.push(value as u8);
    }
    fn length_field(number: u8, payload: &[u8], out: &mut Vec<u8>) {
        varint(((number as u64) << 3) | 2, out);
        varint(payload.len() as u64, out);
        out.extend_from_slice(payload);
    }
    #[test]
    fn audits_file_with_large_raw_tensor_payload() {
        let mut tensor = Vec::new();
        length_field(8, b"weights", &mut tensor);
        // A 32 MiB raw_data field exceeds the parser's ordinary metadata cap.
        varint((9 << 3 | 2) as u64, &mut tensor);
        varint(32 * 1024 * 1024, &mut tensor);
        tensor.resize(tensor.len() + 32 * 1024 * 1024, 0);
        let mut graph = Vec::new();
        length_field(5, &tensor, &mut graph);
        let mut model = Vec::new();
        length_field(7, &graph, &mut model);
        let path =
            std::env::temp_dir().join(format!("onnx-large-payload-{}.onnx", std::process::id()));
        std::fs::write(&path, model).unwrap();
        let limits = Limits {
            tensor_bytes: 32 * 1024 * 1024,
            ..Limits::default()
        };
        let report = audit_file(&path, &limits).unwrap();
        let _ = std::fs::remove_file(path);
        assert!(!report.diagnostics.iter().any(|d| d.code == "E_PROTOBUF"));
        assert!(!report.diagnostics.iter().any(|d| d.code == "E_NAME_EMPTY"));
        assert_eq!(report.summary.parameters, 1);
    }
    #[test]
    fn propagates_identity_and_broadcast_shapes() {
        let shapes = HashMap::from([
            ("matrix".to_owned(), vec![Some(2), Some(1), Some(4)]),
            ("bias".to_owned(), vec![Some(3), Some(4)]),
        ]);
        let add = Node {
            name: "add".into(),
            op: "Add".into(),
            inputs: vec!["matrix".into(), "bias".into()],
            ..Node::default()
        };
        assert_eq!(
            infer_shape(&add, &shapes),
            Some(vec![Some(2), Some(3), Some(4)])
        );
        let identity = Node {
            name: "copy".into(),
            op: "Identity".into(),
            inputs: vec!["matrix".into()],
            ..Node::default()
        };
        assert_eq!(
            infer_shape(&identity, &shapes),
            shapes.get("matrix").cloned()
        );
        let incompatible = Node {
            name: "bad_add".into(),
            op: "Add".into(),
            inputs: vec!["matrix".into(), "bad_bias".into()],
            ..Node::default()
        };
        let shapes = HashMap::from([
            ("matrix".to_owned(), vec![Some(2), Some(4)]),
            ("bad_bias".to_owned(), vec![Some(3)]),
        ]);
        assert!(shape_conflict(&incompatible, &shapes));
    }
    #[test]
    fn reports_unknown_operator_and_schema_version_mismatch() {
        let mut unknown = model(false);
        let marker = b"Identity";
        let pos = unknown
            .windows(marker.len())
            .position(|w| w == marker)
            .unwrap();
        unknown.splice(pos..pos + marker.len(), b"Unknown!".iter().copied());
        let report = audit_bytes(&unknown, &Limits::default());
        assert!(report.diagnostics.iter().any(|d| d.code == "E_OP_UNKNOWN"));

        let mut unsupported = model(false);
        let pos = unsupported.iter().rposition(|&b| b == 13).unwrap();
        unsupported[pos] = 10;
        let marker = b"Identity";
        let pos = unsupported
            .windows(marker.len())
            .position(|w| w == marker)
            .unwrap();
        unsupported.splice(pos..pos + marker.len(), b"BitShift".iter().copied());
        let report = audit_bytes(&unsupported, &Limits::default());
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.code == "E_OPSET_UNSUPPORTED"));
    }
}
