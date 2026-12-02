use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
const MAX_TENSORS: usize = 10_000;
const MAX_RANK: usize = 32;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub tensors: Vec<Tensor>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tensor {
    pub name: String,
    pub storage: Storage,
    pub view: View,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Storage {
    pub id: String,
    pub bytes: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct View {
    pub offset: i64,
    pub shape: Vec<u64>,
    pub strides: Vec<i64>,
    pub element_bits: u16,
    pub writable: bool,
    #[serde(default)]
    pub reinterpret: bool,
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub kind: String,
    pub tensors: Vec<String>,
    pub ranges: Vec<ByteRange>,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub witness: Option<Witness>,
}

#[derive(Debug, Serialize, Clone, Copy)]
pub struct ByteRange {
    pub start: i128,
    pub end: i128,
}

#[derive(Debug, Serialize)]
pub struct Witness {
    pub indices: Vec<Vec<u64>>,
    pub byte: i128,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub valid: bool,
    pub findings: Vec<Finding>,
}

fn bad(kind: &str, tensor: &Tensor, detail: impl Into<String>, range: ByteRange) -> Finding {
    Finding { kind: kind.into(), tensors: vec![tensor.name.clone()], ranges: vec![range], detail: detail.into(), witness: None }
}

fn reachable(t: &Tensor) -> Result<ByteRange, &'static str> {
    let v = &t.view;
    if v.element_bits == 0 || !v.element_bits.is_multiple_of(8) { return Err("element width must be a positive whole number of bytes"); }
    if v.shape.len() != v.strides.len() || v.shape.len() > MAX_RANK { return Err("shape and stride ranks must match and not exceed 32"); }
    let width = i128::from(v.element_bits / 8);
    if v.shape.contains(&0) { return Ok(ByteRange { start: i128::from(v.offset), end: i128::from(v.offset) }); }
    let mut low = i128::from(v.offset);
    let mut high = low;
    for (&dim, &stride) in v.shape.iter().zip(&v.strides) {
        let span = i128::from(dim - 1).checked_mul(i128::from(stride)).ok_or("stride span overflow")?;
        if span < 0 { low = low.checked_add(span).ok_or("reachable range overflow")?; }
        else { high = high.checked_add(span).ok_or("reachable range overflow")?; }
    }
    Ok(ByteRange { start: low, end: high.checked_add(width).ok_or("reachable range overflow")? })
}

fn address(t: &Tensor, indices: &[u64]) -> Option<i128> {
    indices.iter().zip(&t.view.strides).try_fold(i128::from(t.view.offset), |acc, (&i, &s)| acc.checked_add(i128::from(i).checked_mul(i128::from(s))?))
}

fn witness(a: &Tensor, b: &Tensor, ar: ByteRange, br: ByteRange) -> Option<Witness> {
    let start = ar.start.max(br.start);
    let end = ar.end.min(br.end);
    if start >= end { return None; }
    // Small lexicographic enumeration gives a reproducible exact witness. Large layouts
    // use the range intersection as a conservative byte-level witness.
    fn first(t: &Tensor, target: i128, axis: usize, indices: &mut Vec<u64>) -> bool {
        if axis == t.view.shape.len() { return address(t, indices).is_some_and(|p| p <= target && target < p + i128::from(t.view.element_bits / 8)); }
        for i in 0..t.view.shape[axis].min(4096) { indices.push(i); if first(t, target, axis + 1, indices) { return true; } indices.pop(); }
        false
    }
    let candidate = start;
    let mut ai = Vec::new(); let mut bi = Vec::new();
    if first(a, candidate, 0, &mut ai) && first(b, candidate, 0, &mut bi) { Some(Witness { indices: vec![ai, bi], byte: candidate }) }
    else { Some(Witness { indices: vec![], byte: candidate }) }
}

pub fn analyze(manifest: Manifest) -> Report {
    let mut findings = Vec::new();
    let mut names = BTreeSet::new();
    for t in &manifest.tensors {
        let empty = ByteRange { start: 0, end: 0 };
        if t.name.is_empty() || !names.insert(t.name.clone()) { findings.push(bad("invalid_tensor_name", t, "tensor names must be nonempty and unique", empty)); }
        if t.storage.id.is_empty() { findings.push(bad("invalid_storage", t, "storage id must be nonempty", empty)); }
        match reachable(t) {
            Err(e) => findings.push(bad("invalid_layout", t, e, empty)),
            Ok(r) => {
                if t.view.reinterpret { findings.push(bad("unsafe_reinterpretation", t, "reinterpretation requires an explicit compatible dtype contract; manifests provide none", r)); }
                if r.start < 0 || r.end > i128::from(t.storage.bytes) { findings.push(bad("out_of_bounds", t, "reachable byte range exceeds storage extent", r)); }
                if t.view.writable && t.view.shape.iter().zip(&t.view.strides).any(|(&d, &s)| d > 1 && s == 0) { findings.push(bad("overlapping_writable_view", t, "zero stride repeats writable elements", r)); }
                let mut axes: Vec<(u128, u64)> = t.view.shape.iter().zip(&t.view.strides).filter(|(d,s)| **d > 1 && **s != 0).map(|(&d,&s)| (u128::from(s.unsigned_abs()), d)).collect();
                axes.sort_unstable();
                let mut covered = u128::from(t.view.element_bits / 8);
                for (stride, dim) in axes {
                    if stride < covered && t.view.writable { findings.push(bad("overlapping_writable_view", t, "stride layout permits distinct indices to overlap", r)); break; }
                    covered = covered.saturating_add(stride.saturating_mul(u128::from(dim - 1)));
                }
            }
        }
    }
    for i in 0..manifest.tensors.len() {
        for j in i + 1..manifest.tensors.len() {
            let a = &manifest.tensors[i]; let b = &manifest.tensors[j];
            if a.storage.id != b.storage.id { continue; }
            if let (Ok(ar), Ok(br)) = (reachable(a), reachable(b)) {
                if ar.start < br.end && br.start < ar.end {
                    let conflict = a.view.writable || b.view.writable;
                    findings.push(Finding { kind: if conflict { "writable_alias_conflict" } else { "read_only_overlap" }.into(), tensors: vec![a.name.clone(), b.name.clone()], ranges: vec![ar, br], detail: if conflict { "views share storage bytes and at least one view is writable".into() } else { "read-only views share storage bytes".into() }, witness: witness(a,b,ar,br) });
                }
            }
        }
    }
    findings.sort_by(|a,b| (&a.tensors, &a.kind, &a.detail).cmp(&(&b.tensors, &b.kind, &b.detail)));
    Report { valid: findings.is_empty(), findings }
}

pub fn analyze_json(input: &[u8]) -> Result<Report, String> {
    if input.len() > MAX_MANIFEST_BYTES { return Err("manifest exceeds 4 MiB limit".into()); }
    let manifest: Manifest = serde_json::from_slice(input).map_err(|e| format!("invalid manifest: {e}"))?;
    if manifest.tensors.len() > MAX_TENSORS { return Err("tensor count exceeds 10000".into()); }
    Ok(analyze(manifest))
}
