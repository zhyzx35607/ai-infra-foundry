use serde::Serialize;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, BinaryHeap},
    fmt,
};

const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_ITEMS: usize = 1_000_000;

#[derive(Debug)]
pub struct Error(String);
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
#[derive(Clone, Debug, Serialize)]
pub struct Node {
    pub index: usize,
    pub name: String,
    pub op_type: String,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct ValueLife {
    pub name: String,
    pub first_use: usize,
    pub last_use: usize,
    pub bytes: Option<u64>,
    pub initializer: bool,
}
#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub node_order: Vec<usize>,
    pub levels: Vec<Vec<usize>>,
    pub unresolved_inputs: Vec<String>,
    pub cycle_witness: Vec<usize>,
    pub live_values: Vec<ValueLife>,
    pub estimated_live_value_peaks: Peak,
}
#[derive(Clone, Debug, Serialize)]
pub struct Peak {
    pub values: usize,
    pub known_bytes: u64,
}

#[derive(Default)]
struct Graph {
    nodes: Vec<Node>,
    initializers: BTreeMap<String, Option<u64>>,
    inputs: BTreeSet<String>,
}
fn varint(b: &[u8], p: &mut usize) -> Result<u64, Error> {
    let mut v = 0u64;
    for s in (0..70).step_by(7) {
        let x = *b.get(*p).ok_or_else(|| Error("truncated varint".into()))?;
        *p += 1;
        if s == 63 && x > 1 {
            return Err(Error("varint overflow".into()));
        }
        v |= ((x & 127) as u64) << s;
        if x < 128 {
            return Ok(v);
        }
    }
    Err(Error("varint overflow".into()))
}
fn fields(b: &[u8]) -> Result<Vec<(u32, u8, Vec<u8>)>, Error> {
    let mut p = 0;
    let mut out = Vec::new();
    while p < b.len() {
        if out.len() > MAX_ITEMS {
            return Err(Error("protobuf item limit exceeded".into()));
        }
        let key = varint(b, &mut p)?;
        let n = (key >> 3) as u32;
        let w = (key & 7) as u8;
        if n == 0 {
            return Err(Error("invalid protobuf field number".into()));
        }
        let v = match w {
            0 => varint(b, &mut p)?.to_le_bytes().to_vec(),
            1 => {
                let x = b
                    .get(p..p + 8)
                    .ok_or_else(|| Error("truncated fixed64".into()))?
                    .to_vec();
                p += 8;
                x
            }
            2 => {
                let l = varint(b, &mut p)? as usize;
                if l > b.len().saturating_sub(p) {
                    return Err(Error("truncated length-delimited field".into()));
                }
                let x = b[p..p + l].to_vec();
                p += l;
                x
            }
            5 => {
                let x = b
                    .get(p..p + 4)
                    .ok_or_else(|| Error("truncated fixed32".into()))?
                    .to_vec();
                p += 4;
                x
            }
            _ => return Err(Error("unsupported protobuf wire type".into())),
        };
        out.push((n, w, v));
    }
    Ok(out)
}
fn text(b: &[u8]) -> Result<String, Error> {
    String::from_utf8(b.to_vec()).map_err(|_| Error("invalid UTF-8 in ONNX name".into()))
}
fn graph_model(data: &[u8]) -> Result<Graph, Error> {
    if data.len() > MAX_BYTES {
        return Err(Error("model exceeds 64 MiB limit".into()));
    }
    let mf = fields(data)?;
    let gb = mf
        .iter()
        .find(|(n, _, _)| *n == 7)
        .ok_or_else(|| Error("ModelProto has no graph".into()))?
        .2
        .as_slice();
    let gf = fields(gb)?;
    let mut g = Graph::default();
    for (n, _, v) in gf {
        match n {
            1 => {
                let f = fields(&v)?;
                let mut ins = Vec::new();
                let mut outs = Vec::new();
                let mut name = String::new();
                let mut op = String::new();
                for (k, _, x) in f {
                    match k {
                        1 => ins.push(text(&x)?),
                        2 => outs.push(text(&x)?),
                        3 => name = text(&x)?,
                        4 => op = text(&x)?,
                        _ => {}
                    }
                }
                let index = g.nodes.len();
                g.nodes.push(Node {
                    index,
                    name: if name.is_empty() {
                        format!("node_{index}")
                    } else {
                        name
                    },
                    op_type: op,
                    inputs: ins,
                    outputs: outs,
                });
            }
            5 => {
                let f = fields(&v)?;
                let mut dims = Vec::new();
                let mut typ = 0u64;
                let mut name = String::new();
                for (k, w, x) in f {
                    match k {
                        1 => {
                            if w == 2 {
                                let mut p = 0;
                                while p < x.len() {
                                    dims.push(varint(&x, &mut p)? as i64)
                                }
                            } else {
                                dims.push(i64::from_le_bytes(x[..8].try_into().unwrap()))
                            }
                        }
                        2 => typ = u64::from_le_bytes(x[..8].try_into().unwrap()),
                        8 => name = text(&x)?,
                        _ => {}
                    }
                }
                let size = dims
                    .iter()
                    .try_fold(element_size(typ), |a, d| a.checked_mul((*d).max(0) as u64));
                if !name.is_empty() {
                    g.initializers.insert(name, size);
                }
            }
            11 | 12 => {
                let f = fields(&v)?;
                if let Some((_, _, name)) = f.into_iter().find(|(k, _, _)| *k == 1) {
                    let name = text(&name)?;
                    if n == 11 && !name.is_empty() {
                        g.inputs.insert(name);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(g)
}
fn element_size(t: u64) -> u64 {
    match t {
        1 | 6 | 12 | 13 => 4,
        2 | 3 | 4 | 5 | 7 | 9 | 14 | 15 | 16 => 2,
        10 | 11 => 8,
        8 => 1,
        _ => 0,
    }
}
pub fn analyze(data: &[u8]) -> Result<Plan, Error> {
    let g = graph_model(data)?;
    let n = g.nodes.len();
    let mut producers = BTreeMap::new();
    for node in &g.nodes {
        for o in &node.outputs {
            if o.is_empty() {
                continue;
            }
            if producers.insert(o.clone(), node.index).is_some() {
                return Err(Error(format!("duplicate producer for tensor {o}")));
            }
        }
    }
    let mut deps = vec![BTreeSet::new(); n];
    let mut unresolved = BTreeSet::new();
    for node in &g.nodes {
        for i in &node.inputs {
            if i.is_empty() {
                continue;
            }
            if let Some(&p) = producers.get(i) {
                deps[node.index].insert(p);
            } else if !g.initializers.contains_key(i) && !g.inputs.contains(i) {
                unresolved.insert(i.clone());
            }
        }
    }
    let mut children = vec![Vec::new(); n];
    let mut deg = vec![0; n];
    for i in 0..n {
        deg[i] = deps[i].len();
        for &d in &deps[i] {
            children[d].push(i)
        }
    }
    let mut q = BinaryHeap::new();
    for (i, &d) in deg.iter().enumerate() {
        if d == 0 {
            q.push(Reverse(i));
        }
    }
    let mut order = Vec::new();
    let mut levels = Vec::new();
    let mut level = vec![0; n];
    while !q.is_empty() {
        let mut batch = Vec::new();
        while let Some(Reverse(i)) = q.pop() {
            batch.push(i)
        }
        batch.sort_unstable();
        for &i in &batch {
            order.push(i);
            for &c in &children[i] {
                level[c] = level[c].max(level[i] + 1);
                deg[c] -= 1;
                if deg[c] == 0 {
                    q.push(Reverse(c));
                }
            }
        }
        levels.push(batch)
    }
    let witness = cycle_witness(&deps, &deg);
    let mut lives = BTreeMap::<String, (usize, usize, Option<u64>, bool)>::new();
    for node in &g.nodes {
        let pos = order
            .iter()
            .position(|&i| i == node.index)
            .unwrap_or(node.index);
        for x in &node.inputs {
            if x.is_empty() {
                continue;
            }
            let e = lives.entry(x.clone()).or_insert((
                pos,
                pos,
                g.initializers.get(x).copied().flatten(),
                g.initializers.contains_key(x),
            ));
            e.1 = e.1.max(pos);
        }
        for x in &node.outputs {
            if x.is_empty() {
                continue;
            }
            lives.entry(x.clone()).or_insert((pos, pos, None, false));
        }
    }
    let mut live_values: Vec<_> = lives
        .into_iter()
        .map(
            |(name, (first_use, last_use, bytes, initializer))| ValueLife {
                name,
                first_use,
                last_use,
                bytes,
                initializer,
            },
        )
        .collect();
    live_values.sort_by(|a, b| a.name.cmp(&b.name));
    let mut peak = Peak {
        values: 0,
        known_bytes: 0,
    };
    for p in 0..n {
        let active: Vec<_> = live_values
            .iter()
            .filter(|x| x.first_use <= p && x.last_use >= p)
            .collect();
        peak.values = peak.values.max(active.len());
        peak.known_bytes = peak
            .known_bytes
            .max(active.iter().filter_map(|x| x.bytes).sum());
    }
    Ok(Plan {
        node_order: order,
        levels,
        unresolved_inputs: unresolved.into_iter().collect(),
        cycle_witness: witness,
        live_values,
        estimated_live_value_peaks: peak,
    })
}

fn cycle_witness(deps: &[BTreeSet<usize>], remaining: &[usize]) -> Vec<usize> {
    fn visit(
        v: usize,
        deps: &[BTreeSet<usize>],
        remaining: &[usize],
        state: &mut [u8],
        stack: &mut Vec<usize>,
    ) -> Option<Vec<usize>> {
        state[v] = 1;
        stack.push(v);
        for &next in &deps[v] {
            if remaining[next] == 0 {
                continue;
            }
            if state[next] == 1 {
                let start = stack.iter().position(|&x| x == next).unwrap_or(0);
                let mut path = stack[start..].to_vec();
                path.push(next);
                return Some(path);
            }
            if state[next] == 0 {
                if let Some(path) = visit(next, deps, remaining, state, stack) {
                    return Some(path);
                }
            }
        }
        stack.pop();
        state[v] = 2;
        None
    }
    let mut state = vec![0; deps.len()];
    let mut stack = Vec::new();
    for v in 0..deps.len() {
        if remaining[v] > 0 && state[v] == 0 {
            if let Some(path) = visit(v, deps, remaining, &mut state, &mut stack) {
                return path;
            }
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn v(n: u64) -> Vec<u8> {
        let mut x = Vec::new();
        let mut n = n;
        while n >= 128 {
            x.push((n as u8) | 128);
            n >>= 7;
        }
        x.push(n as u8);
        x
    }
    fn f(n: u64, b: &[u8]) -> Vec<u8> {
        let mut x = v((n << 3) | 2);
        x.extend(v(b.len() as u64));
        x.extend(b);
        x
    }
    fn s(n: u64, t: &str) -> Vec<u8> {
        f(n, t.as_bytes())
    }
    fn node(input: &str, output: &str) -> Vec<u8> {
        let mut n = s(1, input);
        n.extend(s(2, output));
        n.extend(s(4, "Add"));
        f(1, &n)
    }
    fn model(nodes: Vec<Vec<u8>>) -> Vec<u8> {
        let mut g = Vec::new();
        for n in nodes {
            g.extend(n)
        }
        f(7, &g)
    }
    #[test]
    fn stable_levels_and_unresolved_and_cycle() {
        let p = analyze(&model(vec![node("x", "a"), node("x", "b"), node("a", "c")])).unwrap();
        assert_eq!(p.levels, vec![vec![0, 1], vec![2]]);
        assert_eq!(p.unresolved_inputs, vec!["x"]);
        let c = analyze(&model(vec![node("b", "a"), node("a", "b")])).unwrap();
        assert!(!c.cycle_witness.is_empty());
    }
}
