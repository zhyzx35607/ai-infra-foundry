use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Dim {
    Known(i64),
    Unknown(String),
}
type Shape = Vec<Dim>;

#[derive(Debug, Serialize)]
pub struct Diagnostic {
    pub severity: &'static str,
    pub code: &'static str,
    pub message: String,
    pub node: Option<String>,
    pub tensor: Option<String>,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub tensors: BTreeMap<String, Shape>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug)]
struct Field {
    n: u32,
    wire: u8,
    bytes: Vec<u8>,
    integer: u64,
}
fn fields(data: &[u8], max: usize) -> Result<Vec<Field>, String> {
    if data.len() > max {
        return Err("model exceeds byte limit".into());
    }
    let mut p = 0;
    let mut out = Vec::new();
    while p < data.len() {
        let key = varint(data, &mut p)?;
        let n = (key >> 3) as u32;
        let w = (key & 7) as u8;
        if n == 0 {
            return Err("invalid protobuf field".into());
        }
        let (bytes, integer) = match w {
            0 => (Vec::new(), varint(data, &mut p)?),
            1 => {
                if p + 8 > data.len() {
                    return Err("truncated fixed64".into());
                }
                p += 8;
                (Vec::new(), 0)
            }
            2 => {
                let l = varint(data, &mut p)? as usize;
                if l > max || p.checked_add(l).filter(|x| *x <= data.len()).is_none() {
                    return Err("invalid or truncated length-delimited field".into());
                }
                let b = data[p..p + l].to_vec();
                p += l;
                (b, 0)
            }
            5 => {
                if p + 4 > data.len() {
                    return Err("truncated fixed32".into());
                }
                p += 4;
                (Vec::new(), 0)
            }
            _ => return Err("unsupported protobuf wire type".into()),
        };
        out.push(Field {
            n,
            wire: w,
            bytes,
            integer,
        });
        if out.len() > 100_000 {
            return Err("field count limit exceeded".into());
        }
    }
    Ok(out)
}
fn varint(b: &[u8], p: &mut usize) -> Result<u64, String> {
    let mut v = 0u64;
    for s in 0..10 {
        let x = *b.get(*p).ok_or("truncated varint")?;
        *p += 1;
        if s == 9 && x > 1 {
            return Err("varint overflow".into());
        }
        v |= ((x & 127) as u64) << (s * 7);
        if x < 128 {
            return Ok(v);
        }
    }
    Err("varint overflow".into())
}
fn strf(f: &Field) -> String {
    String::from_utf8_lossy(&f.bytes).into_owned()
}
fn dim(data: &[u8]) -> Result<Dim, String> {
    let fs = fields(data, 1_000_000)?;
    for f in fs {
        if f.n == 1 && f.wire == 0 {
            return Ok(Dim::Known(f.integer as i64));
        }
        if f.n == 2 && f.wire == 2 {
            return Ok(Dim::Unknown(strf(&f)));
        }
    }
    Ok(Dim::Unknown("?".into()))
}
fn shape(data: &[u8]) -> Result<Shape, String> {
    let mut v = Vec::new();
    for f in fields(data, 1_000_000)? {
        if f.n == 2 && f.wire == 2 {
            v.push(dim(&f.bytes)?);
            if v.len() > 64 {
                return Err("rank limit exceeded".into());
            }
        }
    }
    Ok(v)
}
fn value_info(data: &[u8]) -> Result<(String, Option<Shape>), String> {
    let mut name = String::new();
    let mut result = None;
    for field in fields(data, 1_000_000)? {
        if field.n == 1 && field.wire == 2 {
            name = strf(&field);
        } else if field.n == 2 && field.wire == 2 {
            for type_field in fields(&field.bytes, 1_000_000)? {
                if type_field.n == 1 && type_field.wire == 2 {
                    for tensor_type in fields(&type_field.bytes, 1_000_000)? {
                        if tensor_type.n == 2 && tensor_type.wire == 2 {
                            for shape_field in fields(&tensor_type.bytes, 1_000_000)? {
                                if shape_field.n == 2 && shape_field.wire == 2 {
                                    result = Some(shape(&shape_field.bytes)?);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    Ok((name, result))
}

fn initializer(data: &[u8]) -> Result<(String, Shape), String> {
    let mut name = String::new();
    let mut dims = Vec::new();
    for f in fields(data, 1_000_000)? {
        if f.n == 1 && f.wire == 0 {
            dims.push(Dim::Known(f.integer as i64));
        } else if f.n == 1 && f.wire == 2 {
            let mut p = 0;
            while p < f.bytes.len() {
                dims.push(Dim::Known(varint(&f.bytes, &mut p)? as i64));
            }
        } else if f.n == 8 && f.wire == 2 {
            name = strf(&f);
        }
    }
    if dims.len() > 64 {
        return Err("rank limit exceeded".into());
    }
    Ok((name, dims))
}
#[derive(Default)]
struct Node {
    op: String,
    name: String,
    inputs: Vec<String>,
    outputs: Vec<String>,
    attrs: BTreeMap<String, Vec<i64>>,
}
fn node(data: &[u8]) -> Result<Node, String> {
    let mut n = Node::default();
    for f in fields(data, 1_000_000)? {
        match f.n {
            1 if f.wire == 2 => n.inputs.push(strf(&f)),
            2 if f.wire == 2 => n.outputs.push(strf(&f)),
            3 if f.wire == 2 => n.name = strf(&f),
            4 if f.wire == 2 => n.op = strf(&f),
            5 if f.wire == 2 => {
                let mut name = String::new();
                let mut ints = Vec::new();
                for a in fields(&f.bytes, 1_000_000)? {
                    if a.n == 1 && a.wire == 2 {
                        name = strf(&a)
                    }
                    if a.n == 7 && a.wire == 0 {
                        ints.push(a.integer as i64)
                    }
                    if a.n == 8 && a.wire == 2 {
                        let mut p = 0;
                        while p < a.bytes.len() {
                            ints.push(varint(&a.bytes, &mut p)? as i64)
                        }
                    }
                }
                if !name.is_empty() {
                    n.attrs.insert(name, ints);
                }
            }
            _ => (),
        }
    }
    Ok(n)
}
pub fn analyze(data: &[u8], max_bytes: usize) -> Result<Report, String> {
    let mut tensors = BTreeMap::new();
    let mut nodes = Vec::new();
    let mut diagnostics = Vec::new();
    let mut graph = None;
    for f in fields(data, max_bytes)? {
        if f.n == 7 && f.wire == 2 {
            graph = Some(f.bytes)
        }
    }
    let g = graph.ok_or("model has no graph")?;
    for f in fields(&g, max_bytes)? {
        if f.n == 5 && f.wire == 2 {
            let (name, shape) = initializer(&f.bytes)?;
            tensors.insert(name, shape);
        }
        if f.n == 11 || f.n == 12 || f.n == 13 {
            if f.wire != 2 {
                continue;
            }
            let (n, s) = value_info(&f.bytes)?;
            if let Some(s) = s {
                tensors.insert(n, s);
            }
        }
        if f.n == 1 && f.wire == 2 {
            nodes.push(node(&f.bytes)?);
        }
    }
    for n in nodes {
        let ins: Vec<Shape> = n
            .inputs
            .iter()
            .filter_map(|x| tensors.get(x).cloned())
            .collect();
        let mut out = None;
        let op = n.op.as_str();
        if op == "Identity" {
            out = ins.first().cloned()
        } else if op == "Transpose" {
            if let Some(s) = ins.first() {
                let perm = n
                    .attrs
                    .get("perm")
                    .cloned()
                    .unwrap_or_else(|| (0..s.len() as i64).rev().collect());
                let mut seen = vec![false; s.len()];
                let valid = perm.len() == s.len()
                    && perm.iter().all(|axis| {
                        if *axis < 0 || *axis as usize >= s.len() {
                            return false;
                        }
                        let slot = &mut seen[*axis as usize];
                        let first_use = !*slot;
                        *slot = true;
                        first_use
                    });
                if valid {
                    out = Some(perm.iter().map(|x| s[*x as usize].clone()).collect())
                } else {
                    diagnostics.push(diag(
                        "error",
                        "invalid_permutation",
                        "Transpose permutation is invalid",
                        &n,
                    ));
                }
            }
        } else if op == "Reshape" {
            if let (Some(s), Some(target)) =
                (ins.first(), n.inputs.get(1).and_then(|x| tensors.get(x)))
            {
                let dims: Vec<i64> = target
                    .iter()
                    .map(|d| if let Dim::Known(x) = d { *x } else { -1 })
                    .collect();
                let total = s.iter().try_fold(1i64, |a, d| {
                    if let Dim::Known(x) = d {
                        a.checked_mul(*x)
                    } else {
                        None
                    }
                });
                let mut infer = None;
                let mut dst = Vec::new();
                for (i, d) in dims.iter().enumerate() {
                    if *d == 0 {
                        dst.push(s.get(i).cloned().unwrap_or(Dim::Unknown("?".into())))
                    } else if *d == -1 {
                        infer = Some(dst.len());
                        dst.push(Dim::Unknown("inferred".into()))
                    } else {
                        dst.push(Dim::Known(*d))
                    }
                }
                if let Some(i) = infer {
                    let known = dst
                        .iter()
                        .enumerate()
                        .filter_map(|(j, d)| {
                            if i == j {
                                None
                            } else if let Dim::Known(x) = d {
                                Some(*x)
                            } else {
                                None
                            }
                        })
                        .product::<i64>();
                    if let Some(t) = total {
                        if known != 0 && t % known == 0 {
                            dst[i] = Dim::Known(t / known)
                        } else {
                            diagnostics.push(diag(
                                "error",
                                "reshape_size_mismatch",
                                "Reshape element counts conflict",
                                &n,
                            ));
                        }
                    }
                }
                out = Some(dst)
            }
        } else if op == "MatMul" {
            if let (Some(a), Some(b)) = (ins.first(), ins.get(1)) {
                if a.len() >= 2 && b.len() >= 2 {
                    let x = &a[a.len() - 1];
                    let y = &b[b.len() - 2];
                    if x != y && matches!((x, y), (Dim::Known(_), Dim::Known(_))) {
                        diagnostics.push(diag(
                            "error",
                            "matmul_dimension_mismatch",
                            "MatMul inner dimensions differ",
                            &n,
                        ));
                    }
                    let mut s = a[..a.len() - 2].to_vec();
                    s.extend([a[a.len() - 2].clone(), b[b.len() - 1].clone()]);
                    out = Some(s)
                } else {
                    diagnostics.push(diag(
                        "unsupported",
                        "matmul_rank",
                        "MatMul requires rank at least two",
                        &n,
                    ));
                }
            }
        } else if matches!(op, "Add" | "Sub" | "Mul" | "Div" | "Pow" | "Max" | "Min") {
            if ins.len() >= 2 {
                out = broadcast(&ins[0], &ins[1], &mut diagnostics, &n)
            }
        } else {
            diagnostics.push(diag(
                "unsupported",
                "unsupported_operator",
                &format!("operator {op} is not analyzed"),
                &n,
            ));
        }
        if let Some(s) = out {
            for x in n.outputs {
                tensors.insert(x, s.clone());
            }
        }
    }
    for (name, s) in &tensors {
        for (i, d) in s.iter().enumerate() {
            if matches!(d, Dim::Unknown(_)) {
                diagnostics.push(Diagnostic {
                    severity: "warning",
                    code: "unknown_dimension",
                    message: format!("dimension {i} is unresolved"),
                    node: None,
                    tensor: Some(name.clone()),
                });
            }
        }
    }
    Ok(Report {
        tensors,
        diagnostics,
    })
}
fn diag(severity: &'static str, code: &'static str, message: &str, n: &Node) -> Diagnostic {
    Diagnostic {
        severity,
        code,
        message: message.into(),
        node: Some(if n.name.is_empty() {
            n.op.clone()
        } else {
            n.name.clone()
        }),
        tensor: n.outputs.first().cloned(),
    }
}
fn broadcast(a: &Shape, b: &Shape, d: &mut Vec<Diagnostic>, n: &Node) -> Option<Shape> {
    let len = a.len().max(b.len());
    let mut o = Vec::new();
    for i in 0..len {
        let x = a
            .get(a.len().wrapping_sub(len - i))
            .unwrap_or(&Dim::Known(1));
        let y = b
            .get(b.len().wrapping_sub(len - i))
            .unwrap_or(&Dim::Known(1));
        let z = match (x, y) {
            (Dim::Known(1), v) | (v, Dim::Known(1)) => v.clone(),
            (Dim::Known(a), Dim::Known(b)) if a == b => Dim::Known(*a),
            (Dim::Known(a), Dim::Known(b)) => {
                d.push(diag(
                    "error",
                    "broadcast_mismatch",
                    &format!("cannot broadcast dimensions {a} and {b}"),
                    n,
                ));
                Dim::Unknown("conflict".into())
            }
            (u, _) => u.clone(),
        };
        o.push(z)
    }
    Some(o)
}
