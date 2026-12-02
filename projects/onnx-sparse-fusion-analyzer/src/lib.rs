use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model { pub tensors: Vec<Tensor>, pub initializers: Vec<Initializer>, pub nodes: Vec<Node> }
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tensor { pub name: String, pub shape: Vec<u64>, pub dtype: String }
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Initializer { pub tensor: String, pub encoding: String, pub nnz: u64, #[serde(default)] pub index_bytes: Option<u8> }
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node { pub name: String, pub op: String, pub inputs: Vec<String>, pub output: String, #[serde(default)] pub quantization: Option<Quantization> }
#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Quantization { pub scale: f64, pub zero_point: i64, pub axis: Option<usize> }

#[derive(Debug, Serialize)]
pub struct Report { pub tensors: Vec<TensorEstimate>, pub fusions: Vec<Fusion>, pub totals: Totals }
#[derive(Debug, Serialize)]
pub struct TensorEstimate { pub tensor: String, pub elements: u64, pub dense_bytes: u64, pub encoding: String, pub nonzero_density: f64, pub encoded_bytes: u64, pub savings_bytes: i64 }
#[derive(Debug, Serialize)]
pub struct Fusion { pub producer: String, pub consumer: String, pub classification: String, pub intermediate_bytes: u64, pub reasons: Vec<String> }
#[derive(Debug, Serialize)]
pub struct Totals { pub dense_initializer_bytes: u64, pub encoded_initializer_bytes: u64, pub initializer_savings_bytes: i64, pub safe_intermediate_bytes: u64, pub conditional_intermediate_bytes: u64 }

fn dtype_bytes(dtype: &str) -> Option<u64> { match dtype { "float32" | "int32" => Some(4), "float16" | "bfloat16" | "int16" => Some(2), "float64" | "int64" => Some(8), "int8" | "uint8" | "bool" => Some(1), _ => None } }
fn product(shape: &[u64]) -> Option<u64> { shape.iter().try_fold(1u64, |a, b| a.checked_mul(*b)) }

impl Model {
    pub fn analyze(&self) -> Result<Report, String> {
        let mut tensors = BTreeMap::new();
        for t in &self.tensors {
            if t.name.is_empty() || tensors.contains_key(t.name.as_str()) { return Err(format!("empty or duplicate tensor name {}", t.name)); }
            let bytes = dtype_bytes(&t.dtype).ok_or_else(|| format!("unsupported dtype {}", t.dtype))?;
            let count = product(&t.shape).ok_or_else(|| format!("shape overflow for {}", t.name))?;
            tensors.insert(t.name.as_str(), (count, bytes, t));
        }
        let mut estimates = Vec::new();
        let mut seen_init = BTreeSet::new();
        for i in &self.initializers {
            if !seen_init.insert(&i.tensor) { return Err(format!("duplicate initializer {}", i.tensor)); }
            let (count, width, _) = tensors.get(i.tensor.as_str()).ok_or_else(|| format!("initializer references unknown tensor {}", i.tensor))?;
            if i.nnz > *count { return Err(format!("initializer {} nnz exceeds element count", i.tensor)); }
            let encoded = match i.encoding.as_str() {
                "dense" => count.checked_mul(*width),
                "coo" => i.nnz.checked_mul(width + i.index_bytes.unwrap_or(4) as u64 * 2),
                "csr" if tensors[ i.tensor.as_str() ].2.shape.len() == 2 => i.nnz.checked_mul(width + i.index_bytes.unwrap_or(4) as u64).and_then(|v| v.checked_add((tensors[i.tensor.as_str()].2.shape[0] + 1).checked_mul(i.index_bytes.unwrap_or(4) as u64)?)),
                "csr" => return Err(format!("CSR initializer {} must be rank two", i.tensor)),
                _ => return Err(format!("unsupported initializer encoding {}", i.encoding)),
            }.ok_or_else(|| format!("storage estimate overflow for {}", i.tensor))?;
            let dense = count.checked_mul(*width).ok_or("dense storage estimate overflow")?;
            estimates.push(TensorEstimate { tensor: i.tensor.clone(), elements: *count, dense_bytes: dense, encoding: i.encoding.clone(), nonzero_density: if *count == 0 { 0.0 } else { i.nnz as f64 / *count as f64 }, encoded_bytes: encoded, savings_bytes: dense as i64 - encoded as i64 });
        }
        let mut consumers: BTreeMap<&str, Vec<&Node>> = BTreeMap::new();
        let mut node_names = BTreeSet::new();
        for n in &self.nodes {
            if !node_names.insert(&n.name) { return Err(format!("duplicate node name {}", n.name)); }
            for input in &n.inputs { consumers.entry(input).or_default().push(n); }
            if let Some(q) = &n.quantization { if !q.scale.is_finite() || q.scale <= 0.0 { return Err(format!("node {} has invalid quantization scale", n.name)); } }
        }
        let mut producers = BTreeMap::new();
        for n in &self.nodes {
            if producers.insert(n.output.as_str(), n).is_some() { return Err(format!("multiple nodes produce tensor {}", n.output)); }
        }
        let mut fusions = Vec::new();
        for p in &self.nodes {
            let Some(next) = consumers.get(p.output.as_str()) else { continue };
            if next.len() != 1 {
                fusions.push(Fusion { producer: p.name.clone(), consumer: "<fan-out>".into(), classification: "unsupported".into(), intermediate_bytes: tensors.get(p.output.as_str()).and_then(|x| x.0.checked_mul(x.1)).unwrap_or(0), reasons: vec![format!("intermediate has {} consumers; fusion could change observable fan-out semantics", next.len())] });
                continue;
            }
            let c = next[0];
            let mut reasons: Vec<String> = Vec::new();
            let tensor_p = tensors.get(p.output.as_str());
            let tensor_c = tensors.get(c.output.as_str());
            let shape_p = tensor_p.map(|x| &x.2.shape);
            let shape_c = tensor_c.map(|x| &x.2.shape);
            let intermediate = tensor_p.and_then(|x| x.0.checked_mul(x.1)).unwrap_or(0);
            if !matches!(p.op.as_str(), "Relu" | "Clip" | "Add" | "Mul" | "Identity" | "MatMul" | "Gemm" | "Conv" | "QuantizeLinear" | "DequantizeLinear") || !matches!(c.op.as_str(), "Relu" | "Clip" | "Add" | "Mul" | "Identity" | "MatMul" | "Gemm" | "Conv" | "QuantizeLinear" | "DequantizeLinear") { reasons.push("operator outside supported fusion subset".into()); }
            if shape_p.is_none() || shape_c.is_none() { reasons.push("missing intermediate or output shape metadata".into()); }
            else if shape_p != shape_c { reasons.push("intermediate and consumer output shapes differ".into()); }
            if p.quantization != c.quantization { reasons.push("quantization annotations differ or are not preserved".into()); }
            let unsupported = reasons.iter().any(|r| r.contains("outside supported") || r.contains("missing") || r.contains("shapes differ") || r.contains("quantization"));
            let conditional = !unsupported && (p.quantization.is_some() || matches!(p.op.as_str(), "MatMul" | "Gemm" | "Conv") || matches!(c.op.as_str(), "MatMul" | "Gemm" | "Conv"));
            if conditional { reasons.push("requires target-runtime kernel and numerical validation".into()); }
            if reasons.is_empty() { reasons.push("single-consumer edge; known shapes and identical quantization metadata".into()); }
            fusions.push(Fusion { producer: p.name.clone(), consumer: c.name.clone(), classification: if unsupported { "unsupported" } else if conditional { "conditional" } else { "safe" }.into(), intermediate_bytes: intermediate, reasons });
        }
        fusions.sort_by(|a, b| (&a.producer, &a.consumer).cmp(&(&b.producer, &b.consumer)));
        let dense: u64 = estimates.iter().map(|e| e.dense_bytes).sum();
        let encoded: u64 = estimates.iter().map(|e| e.encoded_bytes).sum();
        let safe = fusions.iter().filter(|f| f.classification == "safe").map(|f| f.intermediate_bytes).sum();
        let conditional = fusions.iter().filter(|f| f.classification == "conditional").map(|f| f.intermediate_bytes).sum();
        Ok(Report { tensors: estimates, fusions, totals: Totals { dense_initializer_bytes: dense, encoded_initializer_bytes: encoded, initializer_savings_bytes: dense as i64 - encoded as i64, safe_intermediate_bytes: safe, conditional_intermediate_bytes: conditional } })
    }
}
