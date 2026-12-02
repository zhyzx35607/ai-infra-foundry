use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::Path;

pub const MAX_MODEL_BYTES: usize = 64 * 1024 * 1024;
const MAX_ITEMS: usize = 1_000_000;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Format(String),
    Limit(&'static str),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Format(s) => write!(f, "invalid ONNX protobuf: {s}"),
            Self::Limit(s) => write!(f, "ONNX input exceeds limit: {s}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tensor {
    pub name: String,
    pub shape: Option<Vec<u64>>,
    pub elem_type: Option<i32>,
    pub bytes: Option<u64>,
    pub start: usize,
    pub end: usize,
    pub output: bool,
    pub initializer: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Diagnostic {
    pub tensor: String,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Allocation {
    pub tensor: String,
    pub offset: u64,
    pub size: u64,
    pub start: usize,
    pub end: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub node_count: usize,
    pub tensors: Vec<Tensor>,
    pub allocations: Vec<Allocation>,
    pub peak_bytes: u64,
    pub peak_at_node: usize,
    pub peak_contributors: Vec<String>,
    pub reserved_bytes: u64,
    pub fragmentation_bytes: u64,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Default)]
struct ValueInfo {
    shape: Option<Vec<u64>>,
    elem: Option<i32>,
}
#[derive(Default)]
struct Node {
    inputs: Vec<String>,
    outputs: Vec<String>,
}

pub fn analyze_file(path: impl AsRef<Path>) -> Result<Report, Error> {
    let meta = fs::metadata(path.as_ref())?;
    if meta.len() as u128 > MAX_MODEL_BYTES as u128 {
        return Err(Error::Limit("file size"));
    }
    analyze(&fs::read(path)?)
}
pub fn analyze(data: &[u8]) -> Result<Report, Error> {
    if data.len() > MAX_MODEL_BYTES {
        return Err(Error::Limit("file size"));
    }
    let mut model = Reader::new(data);
    let mut graph_blob = None;
    while let Some((field, wire)) = model.key()? {
        if field == 7 && wire == 2 {
            graph_blob = Some(model.bytes()?);
        } else {
            model.skip(wire)?;
        }
    }
    let graph_blob = graph_blob.ok_or_else(|| Error::Format("missing graph".into()))?;
    let mut r = Reader::new(graph_blob);
    let mut nodes = Vec::new();
    let mut infos = BTreeMap::<String, ValueInfo>::new();
    let mut init = BTreeSet::new();
    let mut outputs = BTreeSet::new();
    while let Some((field, wire)) = r.key()? {
        match (field, wire) {
            (1, 2) => {
                bounded(nodes.len())?;
                nodes.push(parse_node(r.bytes()?)?);
            }
            (5, 2) => {
                let b = r.bytes()?;
                let name = parse_string_field(b, 8)?.unwrap_or_default();
                if !name.is_empty() {
                    init.insert(name);
                }
            }
            (11, 2) | (13, 2) => {
                let b = r.bytes()?;
                if let Some((name, vi)) = parse_value_info(b)? {
                    infos.insert(name, vi);
                }
            }
            (12, 2) => {
                let b = r.bytes()?;
                let name = parse_string_field(b, 8)?.unwrap_or_default();
                if !name.is_empty() {
                    outputs.insert(name);
                }
            }
            _ => r.skip(wire)?,
        }
    }
    if nodes.len() > MAX_ITEMS {
        return Err(Error::Limit("node count"));
    }
    let mut producers = BTreeMap::new();
    for (i, n) in nodes.iter().enumerate() {
        for o in &n.outputs {
            producers.insert(o.clone(), i);
        }
    }
    let horizon = nodes.len();
    let mut names = BTreeSet::new();
    names.extend(infos.keys().cloned());
    names.extend(init.iter().cloned());
    names.extend(outputs.iter().cloned());
    for n in &nodes {
        names.extend(n.outputs.iter().cloned());
    }
    let mut tensors = Vec::new();
    let mut diagnostics = Vec::new();
    for name in names {
        let info = infos.get(&name);
        let start = producers.get(&name).copied().unwrap_or(0);
        let mut end = start;
        for (i, n) in nodes.iter().enumerate() {
            if n.inputs.iter().any(|x| x == &name) {
                end = end.max(i);
            }
        }
        let output = outputs.contains(&name);
        let initializer = init.contains(&name);
        if output {
            end = horizon;
        }
        let shape = info.and_then(|x| x.shape.clone());
        let elem = info.and_then(|x| x.elem);
        let bytes = match (&shape, elem) {
            (Some(s), Some(t)) => {
                element_size(t).and_then(|unit| s.iter().try_fold(unit, |a, d| a.checked_mul(*d)))
            }
            _ => None,
        };
        if !initializer && !producers.contains_key(&name) && !outputs.contains(&name) {
            continue;
        }
        if bytes.is_none() {
            diagnostics.push(Diagnostic {
                tensor: name.clone(),
                reason: match (&shape, elem) {
                    (None, _) => "shape metadata missing or symbolic".into(),
                    (_, None) => "element type missing or unsupported".into(),
                    _ => "tensor byte size overflow".into(),
                },
            });
        }
        tensors.push(Tensor {
            name,
            shape,
            elem_type: elem,
            bytes,
            start,
            end,
            output,
            initializer,
        });
    }
    // Immutable initializers are reported but excluded from transient allocation accounting.
    let alloc_tensors: Vec<_> = tensors
        .iter()
        .filter(|t| !t.initializer && t.bytes.is_some())
        .collect();
    let mut order = alloc_tensors.clone();
    order.sort_by(|a, b| a.start.cmp(&b.start).then(a.name.cmp(&b.name)));
    let mut active: Vec<Allocation> = Vec::new();
    let mut free: Vec<(u64, u64)> = Vec::new();
    let mut allocations = Vec::new();
    let mut high = 0u64;
    let mut peak = 0u64;
    let mut peak_at = 0usize;
    let mut peak_contributors = Vec::new();
    for t in order {
        let mut keep = Vec::new();
        for a in active.drain(..) {
            if a.end < t.start {
                free.push((a.offset, a.size));
            } else {
                keep.push(a);
            }
        }
        active = keep;
        coalesce(&mut free);
        let size = t.bytes.unwrap();
        let choice = free
            .iter()
            .enumerate()
            .filter(|(_, (_, s))| *s >= size)
            .min_by_key(|(_, (_, s))| *s)
            .map(|(i, _)| i);
        let offset = if let Some(i) = choice {
            let (off, avail) = free.remove(i);
            if avail > size {
                free.push((off + size, avail - size));
            }
            off
        } else {
            let off = high;
            high = high
                .checked_add(size)
                .ok_or_else(|| Error::Format("allocation size overflow".into()))?;
            off
        };
        let a = Allocation {
            tensor: t.name.clone(),
            offset,
            size,
            start: t.start,
            end: t.end,
        };
        active.push(a.clone());
        allocations.push(a);
        let live: Vec<_> = allocations
            .iter()
            .filter(|a| a.start <= t.start && a.end >= t.start)
            .collect();
        let total: u64 = live.iter().map(|a| a.size).sum();
        if total > peak {
            peak = total;
            peak_at = t.start;
            peak_contributors = live.into_iter().map(|a| a.tensor.clone()).collect();
            peak_contributors.sort();
        }
    }
    let live_peak: u64 = allocations.iter().map(|a| a.size).sum();
    let reserved = high;
    let fragmentation = reserved.saturating_sub(live_peak.min(reserved));
    tensors.sort_by(|a, b| a.name.cmp(&b.name));
    allocations.sort_by(|a, b| a.tensor.cmp(&b.tensor));
    Ok(Report {
        node_count: nodes.len(),
        tensors,
        allocations,
        peak_bytes: peak,
        peak_at_node: peak_at,
        peak_contributors,
        reserved_bytes: reserved,
        fragmentation_bytes: fragmentation,
        diagnostics,
    })
}
fn bounded(n: usize) -> Result<(), Error> {
    if n >= MAX_ITEMS {
        Err(Error::Limit("item count"))
    } else {
        Ok(())
    }
}
fn element_size(t: i32) -> Option<u64> {
    match t {
        1 | 6 | 12 | 14 => Some(4),
        2 | 3 | 9 => Some(1),
        4 | 5 | 10 | 16 => Some(2),
        7 | 11 | 13 => Some(8),
        15 => Some(16),
        _ => None,
    }
}
fn coalesce(v: &mut Vec<(u64, u64)>) {
    v.sort();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (o, s) in v.drain(..) {
        if let Some(last) = out.last_mut() {
            if last.0 + last.1 == o {
                last.1 += s;
                continue;
            }
        }
        out.push((o, s));
    }
    *v = out;
}
fn parse_node(b: &[u8]) -> Result<Node, Error> {
    let mut r = Reader::new(b);
    let mut n = Node::default();
    while let Some((f, w)) = r.key()? {
        match (f, w) {
            (1, 2) => n.inputs.push(as_string(r.bytes()?)?),
            (2, 2) => n.outputs.push(as_string(r.bytes()?)?),
            _ => r.skip(w)?,
        }
    }
    Ok(n)
}
fn parse_value_info(b: &[u8]) -> Result<Option<(String, ValueInfo)>, Error> {
    let mut r = Reader::new(b);
    let mut name = None;
    let mut info = ValueInfo::default();
    while let Some((f, w)) = r.key()? {
        match (f, w) {
            (1, 2) => name = Some(as_string(r.bytes()?)?),
            (2, 2) => parse_type(r.bytes()?, &mut info)?,
            _ => r.skip(w)?,
        }
    }
    Ok(name.map(|n| (n, info)))
}
fn parse_type(b: &[u8], info: &mut ValueInfo) -> Result<(), Error> {
    let mut r = Reader::new(b);
    while let Some((f, w)) = r.key()? {
        if f == 1 && w == 2 {
            parse_tensor_type(r.bytes()?, info)?
        } else {
            r.skip(w)?
        }
    }
    Ok(())
}
fn parse_tensor_type(b: &[u8], info: &mut ValueInfo) -> Result<(), Error> {
    let mut r = Reader::new(b);
    while let Some((f, w)) = r.key()? {
        match (f, w) {
            (1, 0) => info.elem = Some(r.varint()? as i32),
            (2, 2) => info.shape = parse_shape(r.bytes()?)?,
            _ => r.skip(w)?,
        }
    }
    Ok(())
}
fn parse_shape(b: &[u8]) -> Result<Option<Vec<u64>>, Error> {
    let mut r = Reader::new(b);
    let mut dims = Vec::new();
    let mut known = true;
    while let Some((f, w)) = r.key()? {
        if f == 1 && w == 2 {
            bounded(dims.len())?;
            let mut d = Reader::new(r.bytes()?);
            let mut value = None;
            while let Some((df, dw)) = d.key()? {
                match (df, dw) {
                    (1, 0) => value = Some(d.varint()?),
                    (2, 2) => {
                        let _ = d.bytes()?;
                        value = None
                    }
                    _ => d.skip(dw)?,
                }
            }
            if let Some(v) = value {
                dims.push(v)
            } else {
                known = false
            }
        } else {
            r.skip(w)?
        }
    }
    Ok(known.then_some(dims))
}
fn parse_string_field(b: &[u8], wanted: u32) -> Result<Option<String>, Error> {
    let mut r = Reader::new(b);
    let mut result = None;
    while let Some((f, w)) = r.key()? {
        if f == wanted && w == 2 {
            result = Some(as_string(r.bytes()?)?)
        } else {
            r.skip(w)?
        }
    }
    Ok(result)
}
fn as_string(b: &[u8]) -> Result<String, Error> {
    String::from_utf8(b.to_vec()).map_err(|_| Error::Format("invalid UTF-8 name".into()))
}
struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, p: 0 }
    }
    fn varint(&mut self) -> Result<u64, Error> {
        let mut v = 0;
        for shift in (0..70).step_by(7) {
            let byte = *self
                .b
                .get(self.p)
                .ok_or_else(|| Error::Format("truncated varint".into()))?;
            self.p += 1;
            if shift == 63 && byte > 1 {
                return Err(Error::Format("varint overflow".into()));
            }
            v |= ((byte & 127) as u64) << shift;
            if byte < 128 {
                return Ok(v);
            }
        }
        Err(Error::Format("varint overflow".into()))
    }
    fn key(&mut self) -> Result<Option<(u32, u8)>, Error> {
        if self.p == self.b.len() {
            return Ok(None);
        }
        let k = self.varint()?;
        let f = (k >> 3) as u32;
        let w = (k & 7) as u8;
        if f == 0 {
            return Err(Error::Format("zero field number".into()));
        }
        Ok(Some((f, w)))
    }
    fn bytes(&mut self) -> Result<&'a [u8], Error> {
        let n = self.varint()? as usize;
        let end = self
            .p
            .checked_add(n)
            .filter(|x| *x <= self.b.len())
            .ok_or_else(|| Error::Format("truncated length-delimited field".into()))?;
        let b = &self.b[self.p..end];
        self.p = end;
        Ok(b)
    }
    fn skip(&mut self, w: u8) -> Result<(), Error> {
        match w {
            0 => {
                self.varint()?;
            }
            1 => self.advance(8)?,
            2 => {
                self.bytes()?;
            }
            5 => self.advance(4)?,
            _ => return Err(Error::Format("unsupported wire type".into())),
        }
        Ok(())
    }
    fn advance(&mut self, n: usize) -> Result<(), Error> {
        self.p = self
            .p
            .checked_add(n)
            .filter(|x| *x <= self.b.len())
            .ok_or_else(|| Error::Format("truncated fixed-width field".into()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn v(mut n: u64) -> Vec<u8> {
        let mut x = Vec::new();
        while n >= 128 {
            x.push((n as u8) | 128);
            n >>= 7;
        }
        x.push(n as u8);
        x
    }
    fn fld(n: u64, b: &[u8]) -> Vec<u8> {
        let mut x = v((n << 3) | 2);
        x.extend(v(b.len() as u64));
        x.extend(b);
        x
    }
    fn vi(name: &str, dims: &[u64]) -> Vec<u8> {
        let mut shape = Vec::new();
        for d in dims {
            shape.extend(fld(1, &{
                let mut x = v(8);
                x.extend(v(*d));
                x
            }));
        }
        let mut tt = v(8);
        tt.extend(v(1));
        tt.extend(fld(2, &shape));
        let ty = fld(1, &tt);
        let mut info = fld(1, name.as_bytes());
        info.extend(fld(2, &ty));
        info
    }
    fn model() -> Vec<u8> {
        let mut graph = Vec::new();
        for (inputs, output) in [
            (vec![], "x"),
            (vec!["x"], "a"),
            (vec!["x"], "b"),
            (vec!["a", "b"], "c"),
        ] {
            let mut node = Vec::new();
            for input in inputs {
                node.extend(fld(1, input.as_bytes()));
            }
            node.extend(fld(2, output.as_bytes()));
            graph.extend(fld(1, &node));
            graph.extend(fld(13, &vi(output, &[4])));
        }
        graph.extend(fld(12, &vi("c", &[4])));
        fld(7, &graph)
    }
    #[test]
    fn branching_output_and_reuse_peak_match_reference() {
        let r = analyze(&model()).unwrap();
        assert_eq!(r.peak_bytes, 48);
        assert_eq!(r.peak_contributors.len(), 3);
        assert!(r.allocations.iter().any(|a| a.offset == 0));
        assert_eq!(r.tensors.iter().find(|t| t.name == "c").unwrap().end, 3);
    }
    #[test]
    fn symbolic_unknown_emits_diagnostic() {
        let mut g = Vec::new();
        let node = fld(2, b"z");
        g.extend(fld(1, &node));
        let shape = fld(1, &fld(2, b"N"));
        let mut tt = v(8);
        tt.extend(v(1));
        tt.extend(fld(2, &shape));
        let vi = fld(2, &fld(1, &tt));
        let mut inf = fld(1, b"z");
        inf.extend(fld(2, &vi));
        g.extend(fld(13, &inf));
        let r = analyze(&fld(7, &g)).unwrap();
        assert!(r.diagnostics.iter().any(|d| d.tensor == "z"));
    }
}
