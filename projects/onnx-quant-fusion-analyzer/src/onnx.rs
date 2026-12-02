//! Small, bounded reader for the ONNX protobuf fields used by the analyzer.
//! It intentionally skips unknown fields and never allocates based on unchecked lengths.
use std::collections::HashMap;

const MAX_MODEL_BYTES: usize = 64 * 1024 * 1024;
const MAX_ITEMS: usize = 1_000_000;
const MAX_STRING: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum Attribute {
    Int(i64),
    Float(f32),
    Ints(Vec<i64>),
    Floats(Vec<f32>),
    String(Vec<u8>),
    Other,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub name: String,
    pub op_type: String,
    pub domain: String,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub attributes: HashMap<String, Attribute>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Tensor {
    pub name: String,
    pub dims: Vec<i64>,
    pub data_type: i64,
    pub float_data: Vec<f32>,
    pub int32_data: Vec<i32>,
    pub int64_data: Vec<i64>,
    pub raw_data: Vec<u8>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct ValueInfo {
    pub elem_type: Option<i64>,
    pub shape: Option<Vec<Option<i64>>>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub initializers: HashMap<String, Tensor>,
    pub value_info: HashMap<String, ValueInfo>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct ParseError(pub String);
impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ParseError {}
type R<T> = Result<T, ParseError>;
fn err(s: &str) -> ParseError {
    ParseError(s.into())
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, p: 0 }
    }
    fn var(&mut self) -> R<u64> {
        let mut v = 0u64;
        for i in 0..10 {
            let x = *self.b.get(self.p).ok_or_else(|| err("truncated varint"))?;
            self.p += 1;
            if i == 9 && x > 1 {
                return Err(err("varint overflow"));
            }
            v |= u64::from(x & 127) << (i * 7);
            if x < 128 {
                return Ok(v);
            }
        }
        Err(err("varint overflow"))
    }
    fn key(&mut self) -> R<(u32, u8)> {
        let k = self.var()?;
        let f = (k >> 3) as u32;
        let w = (k & 7) as u8;
        if f == 0 || ![0, 1, 2, 5].contains(&w) {
            return Err(err("invalid protobuf field key"));
        }
        Ok((f, w))
    }
    fn bytes(&mut self) -> R<&'a [u8]> {
        let n = usize::try_from(self.var()?).map_err(|_| err("length overflow"))?;
        if n > MAX_STRING {
            return Err(err("protobuf field exceeds size limit"));
        }
        let end = self
            .p
            .checked_add(n)
            .ok_or_else(|| err("length overflow"))?;
        let s = self
            .b
            .get(self.p..end)
            .ok_or_else(|| err("truncated length-delimited field"))?;
        self.p = end;
        Ok(s)
    }
    fn fixed32(&mut self) -> R<u32> {
        let e = self
            .p
            .checked_add(4)
            .ok_or_else(|| err("length overflow"))?;
        let x = self
            .b
            .get(self.p..e)
            .ok_or_else(|| err("truncated fixed32"))?;
        self.p = e;
        Ok(u32::from_le_bytes(x.try_into().unwrap()))
    }
    fn fixed64(&mut self) -> R<u64> {
        let e = self
            .p
            .checked_add(8)
            .ok_or_else(|| err("length overflow"))?;
        let x = self
            .b
            .get(self.p..e)
            .ok_or_else(|| err("truncated fixed64"))?;
        self.p = e;
        Ok(u64::from_le_bytes(x.try_into().unwrap()))
    }
    fn skip(&mut self, w: u8) -> R<()> {
        match w {
            0 => {
                self.var()?;
            }
            1 => {
                self.fixed64()?;
            }
            2 => {
                self.bytes()?;
            }
            5 => {
                self.fixed32()?;
            }
            _ => return Err(err("unsupported wire type")),
        }
        Ok(())
    }
    fn done(&self) -> bool {
        self.p == self.b.len()
    }
}
fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}
fn fields(b: &[u8], mut f: impl FnMut(u32, u8, &mut Reader<'_>) -> R<()>) -> R<()> {
    let mut r = Reader::new(b);
    let mut n = 0;
    while !r.done() {
        n += 1;
        if n > MAX_ITEMS {
            return Err(err("protobuf field count exceeds limit"));
        }
        let (k, w) = r.key()?;
        f(k, w, &mut r)?;
    }
    Ok(())
}
fn unpack_i64(b: &[u8]) -> R<Vec<i64>> {
    let mut r = Reader::new(b);
    let mut v = Vec::new();
    while !r.done() {
        v.push(r.var()? as i64);
        if v.len() > MAX_ITEMS {
            return Err(err("repeated field exceeds limit"));
        }
    }
    Ok(v)
}
fn packed_floats(x: &[u8]) -> Vec<f32> {
    let (chunks, _) = x.as_chunks::<4>();
    chunks
        .iter()
        .map(|c| f32::from_bits(u32::from_le_bytes(*c)))
        .collect()
}
fn attr(b: &[u8]) -> R<(String, Attribute)> {
    let (mut name, mut value) = (String::new(), Attribute::Other);
    fields(b, |k, w, r| {
        match (k, w) {
            (1, 2) => name = text(r.bytes()?),
            (2, 5) => value = Attribute::Float(f32::from_bits(r.fixed32()?)),
            (3, 0) => value = Attribute::Int(r.var()? as i64),
            (4, 2) => value = Attribute::String(r.bytes()?.to_vec()),
            (7, 2) => {
                let x = r.bytes()?;
                if x.len() % 4 != 0 {
                    return Err(err("malformed packed float attribute"));
                }
                value = Attribute::Floats(packed_floats(x))
            }
            (7, 5) => {
                let x = r.fixed32()?;
                match &mut value {
                    Attribute::Floats(v) => v.push(f32::from_bits(x)),
                    _ => value = Attribute::Floats(vec![f32::from_bits(x)]),
                }
            }
            (8, 2) => value = Attribute::Ints(unpack_i64(r.bytes()?)?),
            (8, 0) => {
                let x = r.var()? as i64;
                match &mut value {
                    Attribute::Ints(v) => v.push(x),
                    _ => value = Attribute::Ints(vec![x]),
                }
            }
            _ => r.skip(w)?,
        }
        Ok(())
    })?;
    if name.is_empty() {
        return Err(err("attribute missing name"));
    }
    Ok((name, value))
}
fn node(b: &[u8]) -> R<Node> {
    let mut n = Node {
        name: String::new(),
        op_type: String::new(),
        domain: String::new(),
        inputs: vec![],
        outputs: vec![],
        attributes: HashMap::new(),
    };
    fields(b, |k, w, r| {
        match (k, w) {
            (1, 2) => n.inputs.push(text(r.bytes()?)),
            (2, 2) => n.outputs.push(text(r.bytes()?)),
            (3, 2) => n.name = text(r.bytes()?),
            (4, 2) => n.op_type = text(r.bytes()?),
            (5, 2) => {
                let (a, v) = attr(r.bytes()?)?;
                n.attributes.insert(a, v);
            }
            (7, 2) => n.domain = text(r.bytes()?),
            _ => r.skip(w)?,
        }
        Ok(())
    })?;
    if n.op_type.is_empty() {
        return Err(err("node missing op_type"));
    }
    Ok(n)
}
fn tensor(b: &[u8]) -> R<Tensor> {
    let mut t = Tensor {
        name: String::new(),
        dims: vec![],
        data_type: 0,
        float_data: vec![],
        int32_data: vec![],
        int64_data: vec![],
        raw_data: vec![],
    };
    fields(b, |k, w, r| {
        match (k, w) {
            (1, 2) => t.dims = unpack_i64(r.bytes()?)?,
            (1, 0) => t.dims.push(r.var()? as i64),
            (2, 0) => t.data_type = r.var()? as i64,
            (4, 2) => {
                let x = r.bytes()?;
                if x.len() % 4 != 0 {
                    return Err(err("malformed packed tensor float data"));
                }
                t.float_data = packed_floats(x)
            }
            (4, 5) => t.float_data.push(f32::from_bits(r.fixed32()?)),
            (5, 2) => {
                t.int32_data = unpack_i64(r.bytes()?)?
                    .into_iter()
                    .map(|x| x as i32)
                    .collect()
            }
            (5, 0) => t.int32_data.push(r.var()? as i32),
            (7, 2) => t.int64_data = unpack_i64(r.bytes()?)?,
            (7, 0) => t.int64_data.push(r.var()? as i64),
            (8, 2) => t.name = text(r.bytes()?),
            (9, 2) => t.raw_data = r.bytes()?.to_vec(),
            _ => r.skip(w)?,
        }
        Ok(())
    })?;
    if t.name.is_empty() {
        return Err(err("initializer missing name"));
    }
    Ok(t)
}
fn dim(b: &[u8]) -> R<Option<i64>> {
    let mut d = None;
    fields(b, |k, w, r| {
        match (k, w) {
            (1, 0) => d = Some(r.var()? as i64),
            (2, 2) => {
                r.bytes()?;
            }
            _ => r.skip(w)?,
        }
        Ok(())
    })?;
    Ok(d)
}
fn value_info(b: &[u8]) -> R<(String, ValueInfo)> {
    let (mut name, mut info) = (
        String::new(),
        ValueInfo {
            elem_type: None,
            shape: None,
        },
    );
    fields(b, |k, w, r| {
        match (k, w) {
            (1, 2) => name = text(r.bytes()?),
            (2, 2) => {
                let mut elem = None;
                let mut shape = None;
                fields(r.bytes()?, |a, ww, rr| {
                    if a == 1 && ww == 2 {
                        fields(rr.bytes()?, |x, wx, rx| {
                            match (x, wx) {
                                (1, 0) => elem = Some(rx.var()? as i64),
                                (2, 2) => {
                                    let mut dims = Vec::new();
                                    fields(rx.bytes()?, |y, wy, ry| {
                                        if y == 1 && wy == 2 {
                                            dims.push(dim(ry.bytes()?)?)
                                        } else {
                                            ry.skip(wy)?
                                        }
                                        Ok(())
                                    })?;
                                    shape = Some(dims)
                                }
                                _ => rx.skip(wx)?,
                            }
                            Ok(())
                        })?
                    } else {
                        rr.skip(ww)?
                    }
                    Ok(())
                })?;
                info = ValueInfo {
                    elem_type: elem,
                    shape,
                };
            }
            _ => r.skip(w)?,
        }
        Ok(())
    })?;
    if name.is_empty() {
        return Err(err("value_info missing name"));
    }
    Ok((name, info))
}
fn graph(b: &[u8]) -> R<Graph> {
    let mut g = Graph::default();
    fields(b, |k, w, r| {
        match (k, w) {
            (1, 2) => g.nodes.push(node(r.bytes()?)?),
            (5, 2) => {
                let t = tensor(r.bytes()?)?;
                g.initializers.insert(t.name.clone(), t);
            }
            (11, 2) | (12, 2) | (13, 2) => {
                let (n, v) = value_info(r.bytes()?)?;
                g.value_info.insert(n, v);
            }
            _ => r.skip(w)?,
        }
        Ok(())
    })?;
    Ok(g)
}
pub fn parse_model(bytes: &[u8]) -> R<Graph> {
    if bytes.len() > MAX_MODEL_BYTES {
        return Err(err("model exceeds 64 MiB limit"));
    }
    let mut found = None;
    fields(bytes, |k, w, r| {
        if k == 7 && w == 2 {
            if found.is_some() {
                return Err(err("multiple graphs are unsupported"));
            }
            found = Some(graph(r.bytes()?)?)
        } else {
            r.skip(w)?
        }
        Ok(())
    })?;
    found.ok_or_else(|| err("model has no graph"))
}
