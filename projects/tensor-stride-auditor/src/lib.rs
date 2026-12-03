use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
const MAX_TENSORS: usize = 10_000;
const MAX_RANK: usize = 32;
const MAX_ENUMERATED_ELEMENTS: u64 = 250_000;
const MAX_PAIR_CHECKS: usize = 10_000;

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
    #[serde(default)]
    pub element_bits: Option<u16>,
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
    /// Half-open reachable byte ranges, one for each named tensor.
    pub ranges: Vec<ByteRange>,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub witness: Option<Witness>,
}

#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub start: i128,
    pub end: i128,
}

#[derive(Debug, Serialize)]
pub struct Witness {
    /// Logical indices for each implicated tensor, in `Finding::tensors` order.
    pub indices: Vec<Vec<u64>>,
    /// First byte common to the two element intervals.
    pub byte: i128,
    /// Element byte ranges for each index tuple, in tensor order.
    pub element_ranges: Vec<ByteRange>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub valid: bool,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Copy)]
struct Layout {
    range: ByteRange,
    count: u64,
    width: i128,
    empty: bool,
    offset_valid: bool,
    stride_valid: bool,
}

struct LayoutError {
    kind: &'static str,
    detail: &'static str,
    range: ByteRange,
}

#[derive(Debug, Clone, Copy)]
struct Element {
    start: i128,
    end: i128,
    flat_index: u64,
}

enum AliasShape {
    Empty,
    Dense,
    SparseUnknown,
    Sparse(Vec<Element>),
    Invalid,
}

fn finding(
    kind: &str,
    tensors: Vec<String>,
    ranges: Vec<ByteRange>,
    detail: impl Into<String>,
    witness: Option<Witness>,
) -> Finding {
    Finding {
        kind: kind.into(),
        tensors,
        ranges,
        detail: detail.into(),
        witness,
    }
}

fn bad(kind: &str, tensor: &Tensor, detail: impl Into<String>, range: ByteRange) -> Finding {
    finding(kind, vec![tensor.name.clone()], vec![range], detail, None)
}

fn checked_layout(tensor: &Tensor) -> Result<Layout, LayoutError> {
    let view = &tensor.view;
    let empty_range = ByteRange { start: 0, end: 0 };
    if view.element_bits == 0 || !view.element_bits.is_multiple_of(8) {
        return Err(LayoutError {
            kind: "invalid_layout",
            detail: "element width must be a positive whole number of bytes",
            range: empty_range,
        });
    }
    if view.shape.len() != view.strides.len() {
        return Err(LayoutError {
            kind: "invalid_layout",
            detail: "shape and stride ranks must match",
            range: empty_range,
        });
    }
    if view.shape.len() > MAX_RANK {
        return Err(LayoutError {
            kind: "invalid_layout",
            detail: "tensor rank exceeds 32",
            range: empty_range,
        });
    }

    let count = if view.shape.contains(&0) {
        Some(0)
    } else {
        view.shape
            .iter()
            .try_fold(1_u64, |current, &dimension| current.checked_mul(dimension))
    };
    let width = i128::from(view.element_bits / 8);
    let offset_valid = view.shape.contains(&0) || i128::from(view.offset) % width == 0;
    let stride_valid = view
        .shape
        .iter()
        .zip(&view.strides)
        .all(|(&dimension, &stride)| dimension <= 1 || i128::from(stride) % width == 0);

    let offset = i128::from(view.offset);
    if view.shape.contains(&0) {
        return Ok(Layout {
            range: ByteRange {
                start: offset,
                end: offset,
            },
            count: 0,
            width,
            empty: true,
            offset_valid,
            stride_valid,
        });
    }

    let mut low = offset;
    let mut high = offset;
    for (&dimension, &stride) in view.shape.iter().zip(&view.strides) {
        let span = i128::from(dimension - 1)
            .checked_mul(i128::from(stride))
            .ok_or(LayoutError {
                kind: "arithmetic_overflow",
                detail: "reachable stride span overflow",
                range: empty_range,
            })?;
        if span < 0 {
            low = low.checked_add(span).ok_or(LayoutError {
                kind: "arithmetic_overflow",
                detail: "reachable range overflow",
                range: empty_range,
            })?;
        } else {
            high = high.checked_add(span).ok_or(LayoutError {
                kind: "arithmetic_overflow",
                detail: "reachable range overflow",
                range: empty_range,
            })?;
        }
    }
    let end = high.checked_add(width).ok_or(LayoutError {
        kind: "arithmetic_overflow",
        detail: "reachable range overflow",
        range: empty_range,
    })?;
    let range = ByteRange { start: low, end };
    let Some(count) = count else {
        return Err(LayoutError {
            kind: "arithmetic_overflow",
            detail: "logical element count overflow",
            range,
        });
    };
    Ok(Layout {
        range,
        count,
        width,
        empty: false,
        offset_valid,
        stride_valid,
    })
}

fn address(tensor: &Tensor, flat_index: u64) -> Option<(i128, Vec<u64>)> {
    let mut remainder = flat_index;
    let mut indices = vec![0_u64; tensor.view.shape.len()];
    for axis in (0..tensor.view.shape.len()).rev() {
        let dimension = tensor.view.shape[axis];
        if dimension == 0 {
            return None;
        }
        indices[axis] = remainder % dimension;
        remainder /= dimension;
    }
    let start = indices.iter().zip(&tensor.view.strides).try_fold(
        i128::from(tensor.view.offset),
        |current, (&index, &stride)| {
            i128::from(index)
                .checked_mul(i128::from(stride))
                .and_then(|delta| current.checked_add(delta))
        },
    )?;
    Some((start, indices))
}

fn is_dense(tensor: &Tensor, layout: Layout) -> bool {
    if layout.empty {
        return true;
    }
    let mut axes: Vec<(u128, u64)> = tensor
        .view
        .shape
        .iter()
        .zip(&tensor.view.strides)
        .filter(|(dimension, _)| **dimension > 1)
        .map(|(&dimension, &stride)| (u128::from(stride.unsigned_abs()), dimension))
        .collect();
    axes.sort_unstable();
    let mut covered = layout.width as u128;
    for (stride, dimension) in axes {
        if stride != covered {
            return false;
        }
        let Some(next) = covered.checked_mul(u128::from(dimension)) else {
            return false;
        };
        covered = next;
    }
    covered == (layout.range.end - layout.range.start) as u128
}

fn proven_injective(tensor: &Tensor, layout: Layout) -> bool {
    if layout.empty || layout.count <= 1 {
        return true;
    }
    let mut axes: Vec<(u128, u64)> = tensor
        .view
        .shape
        .iter()
        .zip(&tensor.view.strides)
        .filter(|(dimension, _)| **dimension > 1)
        .map(|(&dimension, &stride)| (u128::from(stride.unsigned_abs()), dimension))
        .collect();
    axes.sort_unstable();
    let mut covered = layout.width as u128;
    for (stride, dimension) in axes {
        if stride < covered {
            return false;
        }
        let Some(span) = stride.checked_mul(u128::from(dimension - 1)) else {
            return false;
        };
        let Some(next) = covered.checked_add(span) else {
            return false;
        };
        covered = next;
    }
    true
}

fn materialize(tensor: &Tensor, layout: Layout) -> Option<Vec<Element>> {
    let capacity = usize::try_from(layout.count).ok()?;
    let mut elements = Vec::with_capacity(capacity);
    for flat_index in 0..layout.count {
        let (start, _) = address(tensor, flat_index)?;
        let end = start.checked_add(layout.width)?;
        elements.push(Element {
            start,
            end,
            flat_index,
        });
    }
    elements.sort_by_key(|element| (element.start, element.end, element.flat_index));
    Some(elements)
}

fn witness_for(a: &Tensor, b: &Tensor, a_element: Element, b_element: Element) -> Witness {
    Witness {
        indices: vec![
            address(a, a_element.flat_index)
                .map(|(_, indices)| indices)
                .unwrap_or_default(),
            address(b, b_element.flat_index)
                .map(|(_, indices)| indices)
                .unwrap_or_default(),
        ],
        byte: a_element.start.max(b_element.start),
        element_ranges: vec![
            ByteRange {
                start: a_element.start,
                end: a_element.end,
            },
            ByteRange {
                start: b_element.start,
                end: b_element.end,
            },
        ],
    }
}

fn dense_element_at(tensor: &Tensor, layout: Layout, byte: i128) -> Option<Element> {
    let width = layout.width;
    let start = layout.range.start.checked_add(
        byte.checked_sub(layout.range.start)?
            .div_euclid(width)
            .checked_mul(width)?,
    )?;
    if start >= layout.range.end {
        return None;
    }
    let mut physical_index = u64::try_from((start - layout.range.start) / width).ok()?;
    let mut indices = vec![0_u64; tensor.view.shape.len()];
    let mut axes: Vec<usize> = (0..tensor.view.shape.len())
        .filter(|&axis| tensor.view.shape[axis] > 1)
        .collect();
    axes.sort_by_key(|&axis| tensor.view.strides[axis].unsigned_abs());
    for axis in axes {
        let dimension = tensor.view.shape[axis];
        let digit = physical_index % dimension;
        physical_index /= dimension;
        indices[axis] = if tensor.view.strides[axis] < 0 {
            dimension - 1 - digit
        } else {
            digit
        };
    }
    let flat_index = indices
        .iter()
        .zip(&tensor.view.shape)
        .try_fold(0_u64, |current, (&index, &dimension)| {
            current.checked_mul(dimension)?.checked_add(index)
        })?;
    Some(Element {
        start,
        end: start.checked_add(width)?,
        flat_index,
    })
}

fn intersect_dense_sparse(
    dense_tensor: &Tensor,
    dense_layout: Layout,
    sparse: &[Element],
) -> Option<(Element, Element)> {
    sparse.iter().find_map(|&element| {
        let byte = dense_layout.range.start.max(element.start);
        if byte >= dense_layout.range.end.min(element.end) {
            return None;
        }
        dense_element_at(dense_tensor, dense_layout, byte).map(|dense| (dense, element))
    })
}

fn intersect_sparse(a: &[Element], b: &[Element]) -> Option<(Element, Element)> {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let left = a[i];
        let right = b[j];
        if left.start < right.end && right.start < left.end {
            return Some((left, right));
        }
        if left.end <= right.start {
            i += 1;
        } else {
            j += 1;
        }
    }
    None
}

fn internal_overlap(elements: &[Element]) -> Option<(Element, Element)> {
    let mut furthest: Option<Element> = None;
    for &current in elements {
        if let Some(previous) = furthest {
            if current.start < previous.end {
                return Some((previous, current));
            }
        }
        if furthest.is_none_or(|previous| current.end > previous.end) {
            furthest = Some(current);
        }
    }
    None
}

fn add_analysis_limit(findings: &mut Vec<Finding>, tensor: &Tensor, range: ByteRange) {
    findings.push(bad(
        "analysis_limit",
        tensor,
        format!("exact alias analysis exceeds its bounded {MAX_ENUMERATED_ELEMENTS}-element enumeration budget"),
        range,
    ));
}

fn add_pair_limit(findings: &mut Vec<Finding>, tensor: &Tensor, range: ByteRange) {
    findings.push(bad(
        "analysis_limit",
        tensor,
        format!("exact pairwise alias analysis exceeds its {MAX_PAIR_CHECKS}-pair budget"),
        range,
    ));
}

fn reinterpretation_error(tensor: &Tensor, layout: Layout) -> Option<&'static str> {
    if !tensor.view.reinterpret {
        return None;
    }
    let target_width = i128::from(tensor.view.element_bits / 8);
    if i128::from(tensor.view.offset) % target_width != 0 {
        return Some("reinterpretation offset is not aligned to the target element width");
    }
    let source_bits = tensor.storage.element_bits?;
    if source_bits == 0 || !source_bits.is_multiple_of(8) {
        return Some("storage element width must be a positive whole number of bytes");
    }
    if i128::from(source_bits / 8) == target_width {
        return None;
    }
    if i128::from(tensor.view.offset) % target_width != 0
        || tensor
            .view
            .shape
            .iter()
            .zip(&tensor.view.strides)
            .any(|(&dimension, &stride)| dimension > 1 && i128::from(stride) % target_width != 0)
        || i128::from(tensor.storage.bytes) % target_width != 0
        || layout.range.start < 0
        || layout.range.end > i128::from(tensor.storage.bytes)
    {
        return Some("reinterpretation is not aligned or does not cover compatible storage bytes");
    }
    None
}

fn analyze(manifest: Manifest) -> Report {
    let mut findings = Vec::new();
    let mut names = BTreeSet::new();
    let mut storage_descriptors: BTreeMap<String, (u64, Option<u16>, usize)> = BTreeMap::new();
    let mut inconsistent_storage = BTreeSet::new();
    let mut layouts = Vec::with_capacity(manifest.tensors.len());
    let mut alias_shapes = Vec::with_capacity(manifest.tensors.len());

    for (index, tensor) in manifest.tensors.iter().enumerate() {
        let empty_range = ByteRange { start: 0, end: 0 };
        let mut storage_valid = true;
        if tensor.name.is_empty() || !names.insert(tensor.name.clone()) {
            findings.push(bad(
                "invalid_tensor_name",
                tensor,
                "tensor names must be nonempty and unique",
                empty_range,
            ));
        }
        if tensor.storage.id.is_empty() {
            storage_valid = false;
            findings.push(bad(
                "invalid_storage",
                tensor,
                "storage id must be nonempty",
                empty_range,
            ));
        }
        if let Some(element_bits) = tensor.storage.element_bits {
            if element_bits == 0 || !element_bits.is_multiple_of(8) {
                storage_valid = false;
                findings.push(bad(
                    "invalid_storage",
                    tensor,
                    "storage element width must be a positive whole number of bytes",
                    empty_range,
                ));
            } else if !tensor
                .storage
                .bytes
                .is_multiple_of(u64::from(element_bits / 8))
            {
                storage_valid = false;
                findings.push(bad(
                    "invalid_storage",
                    tensor,
                    "storage extent must contain a whole number of storage elements",
                    empty_range,
                ));
            }
        }
        if let Some(&(bytes, element_bits, previous_index)) =
            storage_descriptors.get(&tensor.storage.id)
        {
            if bytes != tensor.storage.bytes || element_bits != tensor.storage.element_bits {
                inconsistent_storage.insert(tensor.storage.id.clone());
                let previous = &manifest.tensors[previous_index];
                findings.push(finding(
                    "inconsistent_storage",
                    vec![previous.name.clone(), tensor.name.clone()],
                    vec![empty_range, empty_range],
                    "tensors with the same storage id declare different storage extents or element widths",
                    None,
                ));
            }
        } else {
            storage_descriptors.insert(
                tensor.storage.id.clone(),
                (tensor.storage.bytes, tensor.storage.element_bits, index),
            );
        }

        match checked_layout(tensor) {
            Err(error) => {
                findings.push(bad(error.kind, tensor, error.detail, error.range));
                layouts.push(None);
                alias_shapes.push(AliasShape::Invalid);
            }
            Ok(layout) => {
                if !layout.offset_valid {
                    findings.push(bad(
                        "invalid_offset",
                        tensor,
                        "nonempty view offsets must be aligned to the element byte width",
                        layout.range,
                    ));
                }
                if !layout.stride_valid {
                    findings.push(bad(
                        "invalid_stride",
                        tensor,
                        "nontrivial view strides must be multiples of the element byte width",
                        layout.range,
                    ));
                }
                if let Some(error) = reinterpretation_error(tensor, layout) {
                    findings.push(bad("unsafe_reinterpretation", tensor, error, layout.range));
                } else if tensor.view.reinterpret && tensor.storage.element_bits.is_none() {
                    findings.push(bad(
                        "unsafe_reinterpretation",
                        tensor,
                        "reinterpretation requires the source storage element_bits contract",
                        layout.range,
                    ));
                } else if !tensor.view.reinterpret
                    && tensor
                        .storage
                        .element_bits
                        .is_some_and(|bits| bits != tensor.view.element_bits)
                {
                    findings.push(bad(
                        "dtype_mismatch",
                        tensor,
                        "view element width differs from storage without reinterpret=true",
                        layout.range,
                    ));
                }

                if layout.range.start < 0
                    || layout.range.end > i128::from(tensor.storage.bytes)
                    || (layout.empty && layout.range.start > i128::from(tensor.storage.bytes))
                {
                    findings.push(bad(
                        "out_of_bounds",
                        tensor,
                        "reachable half-open byte range exceeds storage extent",
                        layout.range,
                    ));
                }

                let in_bounds = layout.range.start >= 0
                    && layout.range.end <= i128::from(tensor.storage.bytes)
                    && (!layout.empty || layout.range.start <= i128::from(tensor.storage.bytes));
                let valid =
                    storage_valid && layout.offset_valid && layout.stride_valid && in_bounds;
                let shape = if !valid {
                    AliasShape::Invalid
                } else if layout.empty {
                    AliasShape::Empty
                } else if is_dense(tensor, layout) {
                    AliasShape::Dense
                } else {
                    AliasShape::SparseUnknown
                };
                layouts.push(Some(layout));
                alias_shapes.push(shape);
            }
        }
    }

    let mut remaining_elements = MAX_ENUMERATED_ELEMENTS;
    let mut limit_reported = vec![false; manifest.tensors.len()];

    for (index, tensor) in manifest.tensors.iter().enumerate() {
        let Some(layout) = layouts[index] else {
            continue;
        };
        if !tensor.view.writable || layout.empty || !layout.stride_valid {
            continue;
        }
        if !matches!(&alias_shapes[index], AliasShape::SparseUnknown)
            || proven_injective(tensor, layout)
        {
            continue;
        }
        if layout.count > remaining_elements {
            add_analysis_limit(&mut findings, tensor, layout.range);
            limit_reported[index] = true;
            continue;
        }
        if let Some(elements) = materialize(tensor, layout) {
            remaining_elements -= layout.count;
            if let Some((first, second)) = internal_overlap(&elements) {
                let overlap = ByteRange {
                    start: first.start.max(second.start),
                    end: first.end.min(second.end),
                };
                findings.push(finding(
                    "overlapping_writable_view",
                    vec![tensor.name.clone()],
                    vec![layout.range],
                    "distinct logical indices address overlapping element bytes",
                    Some(Witness {
                        indices: vec![
                            address(tensor, first.flat_index)
                                .map(|(_, indices)| indices)
                                .unwrap_or_default(),
                            address(tensor, second.flat_index)
                                .map(|(_, indices)| indices)
                                .unwrap_or_default(),
                        ],
                        byte: overlap.start,
                        element_ranges: vec![
                            ByteRange {
                                start: first.start,
                                end: first.end,
                            },
                            ByteRange {
                                start: second.start,
                                end: second.end,
                            },
                        ],
                    }),
                ));
            }
            alias_shapes[index] = AliasShape::Sparse(elements);
        } else {
            add_analysis_limit(&mut findings, tensor, layout.range);
            limit_reported[index] = true;
            alias_shapes[index] = AliasShape::Invalid;
        }
    }

    let mut pair_checks = 0_usize;
    'pairs: for i in 0..manifest.tensors.len() {
        for j in i + 1..manifest.tensors.len() {
            let a = &manifest.tensors[i];
            let b = &manifest.tensors[j];
            if a.storage.id != b.storage.id {
                continue;
            }
            pair_checks += 1;
            if pair_checks > MAX_PAIR_CHECKS {
                for (index, tensor) in manifest.tensors.iter().enumerate().skip(i) {
                    if !limit_reported[index]
                        && !matches!(
                            &alias_shapes[index],
                            AliasShape::Invalid | AliasShape::Empty
                        )
                    {
                        let range = layouts[index]
                            .map_or(ByteRange { start: 0, end: 0 }, |layout| layout.range);
                        add_pair_limit(&mut findings, tensor, range);
                        limit_reported[index] = true;
                    }
                }
                break 'pairs;
            }
            if inconsistent_storage.contains(&a.storage.id)
                || matches!(&alias_shapes[i], AliasShape::Invalid | AliasShape::Empty)
                || matches!(&alias_shapes[j], AliasShape::Invalid | AliasShape::Empty)
            {
                continue;
            }
            let (Some(ar), Some(br)) = (layouts[i], layouts[j]) else {
                continue;
            };
            if ar.range.start >= br.range.end || br.range.start >= ar.range.end {
                continue;
            }
            if !ensure_sparse(
                i,
                a,
                ar,
                &mut alias_shapes,
                &mut remaining_elements,
                &mut findings,
                &mut limit_reported,
            ) || !ensure_sparse(
                j,
                b,
                br,
                &mut alias_shapes,
                &mut remaining_elements,
                &mut findings,
                &mut limit_reported,
            ) {
                continue;
            }

            let overlap = match (&alias_shapes[i], &alias_shapes[j]) {
                (AliasShape::Dense, AliasShape::Dense) => {
                    let start = ar.range.start.max(br.range.start);
                    let end = ar.range.end.min(br.range.end);
                    if start < end {
                        dense_element_at(a, ar, start).zip(dense_element_at(b, br, start))
                    } else {
                        None
                    }
                }
                (AliasShape::Dense, AliasShape::Sparse(elements)) => {
                    intersect_dense_sparse(a, ar, elements)
                }
                (AliasShape::Sparse(elements), AliasShape::Dense) => {
                    intersect_dense_sparse(b, br, elements).map(|(dense, sparse)| (sparse, dense))
                }
                (AliasShape::Sparse(left), AliasShape::Sparse(right)) => {
                    intersect_sparse(left, right)
                }
                _ => None,
            };
            if let Some((a_element, b_element)) = overlap {
                let conflict = a.view.writable || b.view.writable;
                findings.push(finding(
                    if conflict {
                        "writable_alias_conflict"
                    } else {
                        "read_only_overlap"
                    },
                    vec![a.name.clone(), b.name.clone()],
                    vec![ar.range, br.range],
                    if conflict {
                        "views contain at least one actual shared byte and at least one is writable"
                    } else {
                        "read-only views contain actual shared element bytes"
                    },
                    Some(witness_for(a, b, a_element, b_element)),
                ));
            }
        }
    }

    findings.sort_by(|left, right| {
        (&left.tensors, &left.kind, &left.detail).cmp(&(&right.tensors, &right.kind, &right.detail))
    });
    Report {
        valid: findings.is_empty(),
        findings,
    }
}

fn ensure_sparse(
    index: usize,
    tensor: &Tensor,
    layout: Layout,
    shapes: &mut [AliasShape],
    remaining_elements: &mut u64,
    findings: &mut Vec<Finding>,
    limit_reported: &mut [bool],
) -> bool {
    match &shapes[index] {
        AliasShape::Dense | AliasShape::Sparse(_) => true,
        AliasShape::Empty | AliasShape::Invalid => false,
        AliasShape::SparseUnknown => {
            if layout.count > *remaining_elements {
                if !limit_reported[index] {
                    add_analysis_limit(findings, tensor, layout.range);
                    limit_reported[index] = true;
                }
                shapes[index] = AliasShape::Invalid;
                return false;
            }
            if let Some(elements) = materialize(tensor, layout) {
                *remaining_elements -= layout.count;
                shapes[index] = AliasShape::Sparse(elements);
                true
            } else {
                if !limit_reported[index] {
                    add_analysis_limit(findings, tensor, layout.range);
                    limit_reported[index] = true;
                }
                shapes[index] = AliasShape::Invalid;
                false
            }
        }
    }
}

pub fn analyze_json(input: &[u8]) -> Result<Report, String> {
    if input.len() > MAX_MANIFEST_BYTES {
        return Err("manifest exceeds 4 MiB limit".into());
    }
    let manifest: Manifest =
        serde_json::from_slice(input).map_err(|error| format!("invalid manifest: {error}"))?;
    if manifest.tensors.len() > MAX_TENSORS {
        return Err("tensor count exceeds 10000".into());
    }
    Ok(analyze(manifest))
}
