use crate::diagnostic::{Diagnostic, DiagnosticCode};
use crate::ir::{DType, Dim, DimExpr, Layout, Node, OperatorInput, TensorType};
use crate::solver::{Constraint, ConstraintKind, Provenance};
use serde_json::Value;

/// The shape and conditional facts produced by one operator.
#[derive(Clone, Debug, PartialEq)]
pub struct InferenceResult {
    pub outputs: Vec<TensorType>,
    pub constraints: Vec<Constraint>,
}

/// Infer an operator's output metadata from its declared attributes and any
/// constant input values. Unknown dimensions remain unknown; symbolic
/// compatibility is recorded as a constraint instead of being guessed.
pub fn infer_operator(
    node: &Node,
    inputs: &[OperatorInput],
) -> Result<InferenceResult, Diagnostic> {
    let op = node.op.to_ascii_lowercase();
    let (shape, constraints) = match op.as_str() {
        "reshape" => infer_reshape(node, inputs)?,
        "broadcast" | "add" | "sub" | "mul" | "div" | "pow" | "maximum" | "minimum" | "equal"
        | "greater" | "less" | "and" | "or" => infer_broadcast(node, inputs)?,
        "matmul" | "gemm" => infer_matmul(node, inputs)?,
        "conv" | "convolution" => infer_conv(node, inputs)?,
        "concat" | "concatenate" => infer_concat(node, inputs)?,
        "slice" => infer_slice(node, inputs)?,
        "gather" => infer_gather(node, inputs)?,
        "transpose" => infer_transpose(node, inputs)?,
        "reduce" | "reducesum" | "reducemean" | "reducemax" | "reducemin" | "reduceprod"
        | "reducel2" => infer_reduce(node, inputs)?,
        _ => {
            return Err(error(
                node,
                DiagnosticCode::UnsupportedOperator,
                format!("operator `{}` has no shape inference rule", node.op),
            ));
        }
    };

    let first = inputs.first().ok_or_else(|| {
        error(
            node,
            DiagnosticCode::InvalidGraph,
            "operator requires at least one input".to_owned(),
        )
    })?;
    let comparison = matches!(op.as_str(), "equal" | "greater" | "less");
    let logical = matches!(op.as_str(), "and" | "or");
    if matches!(
        op.as_str(),
        "broadcast"
            | "add"
            | "sub"
            | "mul"
            | "div"
            | "pow"
            | "maximum"
            | "minimum"
            | "equal"
            | "greater"
            | "less"
            | "and"
            | "or"
            | "matmul"
            | "gemm"
            | "conv"
            | "convolution"
            | "concat"
            | "concatenate"
    ) && inputs
        .iter()
        .any(|input| input.tensor.dtype != first.tensor.dtype)
    {
        return Err(error(
            node,
            DiagnosticCode::TypeMismatch,
            "operator data inputs must have matching dtypes".to_owned(),
        ));
    }
    if logical && first.tensor.dtype != DType::Bool {
        return Err(error(
            node,
            DiagnosticCode::TypeMismatch,
            "logical broadcast operators require bool inputs".to_owned(),
        ));
    }
    let layout = infer_layout(node, inputs, op.as_str(), shape.as_deref())?;
    let output = TensorType {
        dtype: if comparison {
            DType::Bool
        } else {
            first.tensor.dtype.clone()
        },
        shape,
        layout,
    };
    Ok(InferenceResult {
        outputs: vec![output],
        constraints,
    })
}

fn infer_reshape(
    node: &Node,
    inputs: &[OperatorInput],
) -> Result<(Option<Vec<Dim>>, Vec<Constraint>), Diagnostic> {
    let data = input(node, inputs, 0)?;
    let target = if let Some(attribute) = attr(node, "shape") {
        Some(value_i64s(attribute).ok_or_else(|| {
            error(
                node,
                DiagnosticCode::InvalidAttributes,
                "reshape shape must be an integer array".to_owned(),
            )
        })?)
    } else {
        match inputs.get(1).and_then(|i| i.constant.as_ref()) {
            Some(c) if !is_integer_dtype(&c.dtype) => {
                return Err(error(
                    node,
                    DiagnosticCode::InvalidConstant,
                    "reshape shape input must have an integer dtype".to_owned(),
                ));
            }
            Some(c) => Some(
                c.values
                    .iter()
                    .map(Value::as_i64)
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| {
                        error(
                            node,
                            DiagnosticCode::InvalidConstant,
                            "reshape shape values must be signed integers".to_owned(),
                        )
                    })?,
            ),
            None => None,
        }
    };
    let Some(target) = target else {
        return Ok((None, Vec::new()));
    };
    let allowzero = bool_attr(node, "allowzero")?.unwrap_or(false);
    let mut output = Vec::with_capacity(target.len());
    let mut constraints = Vec::new();
    let mut infer_at = None;
    for (axis, value) in target.iter().copied().enumerate() {
        match value {
            -1 => {
                if infer_at.replace(axis).is_some() {
                    return Err(error(
                        node,
                        DiagnosticCode::InvalidAttributes,
                        "reshape target may contain at most one -1".to_owned(),
                    ));
                }
                output.push(Dim::Unknown);
            }
            0 if !allowzero => match &data.tensor.shape {
                Some(source_shape) => {
                    let Some(source) = source_shape.get(axis) else {
                        return Err(error(
                            node,
                            DiagnosticCode::RankMismatch,
                            format!(
                                "reshape zero at axis {axis} exceeds source rank {}",
                                source_shape.len()
                            ),
                        ));
                    };
                    output.push(source.clone());
                }
                None => {
                    output.push(Dim::Unknown);
                    add_rank_constraint(node, 0, axis as u32 + 1, None, &mut constraints);
                }
            },
            v if v >= 0 => output.push(Dim::Known(v as u64)),
            _ => {
                return Err(error(
                    node,
                    DiagnosticCode::InvalidAttributes,
                    format!("invalid reshape dimension {value}"),
                ));
            }
        }
    }

    if let Some(source) = data.tensor.shape.as_ref() {
        let source_product = product_dim(source);
        if let Some(axis) = infer_at {
            let known_target: Vec<Dim> = output
                .iter()
                .enumerate()
                .filter_map(|(i, d)| (i != axis).then_some(d.clone()))
                .collect();
            let denominator = product_dim(&known_target);
            output[axis] = match (source_product.known(), denominator.known()) {
                (Some(total), Some(denom)) if denom != 0 && total % denom == 0 => {
                    Dim::Known(total / denom)
                }
                (Some(total), Some(denom)) if denom == 0 && total == 0 => Dim::Unknown,
                (Some(_total), Some(denom)) if denom == 0 => {
                    return Err(error(
                        node,
                        DiagnosticCode::ShapeMismatch,
                        "reshape cannot infer a dimension when the known target product is zero"
                            .to_owned(),
                    ));
                }
                (Some(_), Some(_)) => {
                    return Err(error(
                        node,
                        DiagnosticCode::ShapeMismatch,
                        "reshape input element count is not divisible by target dimensions"
                            .to_owned(),
                    ));
                }
                _ => Dim::Expr(DimExpr::Quotient {
                    numerator: Box::new(source_product),
                    denominator: Box::new(denominator),
                }),
            };
        } else {
            let target_product = product_dim(&output);
            if let (Some(input_count), Some(target_count)) =
                (source_product.known(), target_product.known())
            {
                if input_count != target_count {
                    return Err(error(
                        node,
                        DiagnosticCode::ShapeMismatch,
                        format!(
                            "reshape changes element count from {input_count} to {target_count}"
                        ),
                    ));
                }
            } else {
                constraints.push(constraint(
                    node,
                    "reshape preserves the number of elements",
                    ConstraintKind::Equal {
                        left: source_product,
                        right: target_product,
                    },
                ));
            }
        }
    } else {
        if let Some(axis) = infer_at {
            let denominator = product_dim(
                &output
                    .iter()
                    .enumerate()
                    .filter_map(|(i, dim)| (i != axis).then_some(dim.clone()))
                    .collect::<Vec<_>>(),
            );
            output[axis] = Dim::Expr(DimExpr::Quotient {
                numerator: Box::new(Dim::Unknown),
                denominator: Box::new(denominator),
            });
        }
        constraints.push(constraint(
            node,
            "reshape output element count must equal input element count; input rank is unknown",
            ConstraintKind::Equal {
                left: Dim::Unknown,
                right: product_dim(&output),
            },
        ));
    }
    Ok((Some(output), constraints))
}

fn infer_broadcast(
    node: &Node,
    inputs: &[OperatorInput],
) -> Result<(Option<Vec<Dim>>, Vec<Constraint>), Diagnostic> {
    if inputs.len() < 2 {
        return Err(error(
            node,
            DiagnosticCode::InvalidGraph,
            "broadcast requires at least two inputs".to_owned(),
        ));
    }
    let Some(mut shape) = inputs[0].tensor.shape.clone() else {
        return Ok((None, Vec::new()));
    };
    let mut constraints = Vec::new();
    for input in &inputs[1..] {
        let Some(next) = &input.tensor.shape else {
            return Ok((None, constraints));
        };
        let rank = shape.len().max(next.len());
        let mut result = vec![Dim::Known(1); rank];
        for offset in 0..rank {
            let left = shape
                .len()
                .checked_sub(offset + 1)
                .and_then(|i| shape.get(i))
                .cloned()
                .unwrap_or(Dim::Known(1));
            let right = next
                .len()
                .checked_sub(offset + 1)
                .and_then(|i| next.get(i))
                .cloned()
                .unwrap_or(Dim::Known(1));
            result[rank - offset - 1] = broadcast_dim(node, left, right, &mut constraints)?;
        }
        shape = result;
    }
    Ok((Some(shape), constraints))
}

fn broadcast_dim(
    node: &Node,
    left: Dim,
    right: Dim,
    constraints: &mut Vec<Constraint>,
) -> Result<Dim, Diagnostic> {
    match (&left, &right) {
        (Dim::Known(1), _) => Ok(right),
        (_, Dim::Known(1)) => Ok(left),
        (Dim::Known(a), Dim::Known(b)) if a == b => Ok(left),
        (Dim::Known(a), Dim::Known(b)) => Err(error(
            node,
            DiagnosticCode::ShapeMismatch,
            format!("cannot broadcast dimensions {a} and {b}"),
        )),
        _ if same_proven_dim(&left, &right) => Ok(left),
        _ => {
            constraints.push(constraint(
                node,
                "broadcast dimensions must be equal or one",
                ConstraintKind::Broadcastable {
                    left: left.clone(),
                    right: right.clone(),
                },
            ));
            Ok(Dim::Expr(DimExpr::Broadcast {
                left: Box::new(left),
                right: Box::new(right),
            }))
        }
    }
}

fn infer_matmul(
    node: &Node,
    inputs: &[OperatorInput],
) -> Result<(Option<Vec<Dim>>, Vec<Constraint>), Diagnostic> {
    let a = input(node, inputs, 0)?;
    let b = input(node, inputs, 1)?;
    if a.tensor.shape.as_ref().is_some_and(Vec::is_empty)
        || b.tensor.shape.as_ref().is_some_and(Vec::is_empty)
    {
        return Err(error(
            node,
            DiagnosticCode::RankMismatch,
            "matmul inputs must have rank at least one".to_owned(),
        ));
    }
    let (Some(a), Some(b)) = (&a.tensor.shape, &b.tensor.shape) else {
        let mut constraints = Vec::new();
        for (index, input) in inputs.iter().take(2).enumerate() {
            if input.tensor.shape.is_none() {
                add_rank_constraint(node, index, 1, None, &mut constraints);
            }
        }
        return Ok((None, constraints));
    };
    if a.is_empty() || b.is_empty() {
        return Err(error(
            node,
            DiagnosticCode::RankMismatch,
            "matmul inputs must have rank at least one".to_owned(),
        ));
    }
    let ta = bool_attr(node, "transpose_a")?
        .or(bool_attr(node, "transA")?)
        .unwrap_or(false);
    let tb = bool_attr(node, "transpose_b")?
        .or(bool_attr(node, "transB")?)
        .unwrap_or(false);
    let (m, k_a) = if a.len() == 1 {
        (None, a[0].clone())
    } else if ta {
        (Some(a[a.len() - 1].clone()), a[a.len() - 2].clone())
    } else {
        (Some(a[a.len() - 2].clone()), a[a.len() - 1].clone())
    };
    let (k_b, n) = if b.len() == 1 {
        (b[0].clone(), None)
    } else if tb {
        (b[b.len() - 1].clone(), Some(b[b.len() - 2].clone()))
    } else {
        (b[b.len() - 2].clone(), Some(b[b.len() - 1].clone()))
    };
    let mut constraints = Vec::new();
    constrain_equal(
        node,
        k_a,
        k_b,
        "matmul contraction dimensions match",
        &mut constraints,
    )?;

    let a_batch_end = a.len().saturating_sub(2);
    let b_batch_end = b.len().saturating_sub(2);
    let mut batch = broadcast_shapes(node, &a[..a_batch_end], &b[..b_batch_end], &mut constraints)?;
    if let Some(m) = m {
        batch.push(m);
    }
    if let Some(n) = n {
        batch.push(n);
    }
    Ok((Some(batch), constraints))
}

fn infer_conv(
    node: &Node,
    inputs: &[OperatorInput],
) -> Result<(Option<Vec<Dim>>, Vec<Constraint>), Diagnostic> {
    let x = input(node, inputs, 0)?;
    let w = input(node, inputs, 1)?;
    if x.tensor.shape.as_ref().is_some_and(|shape| shape.len() < 3)
        || w.tensor.shape.as_ref().is_some_and(|shape| shape.len() < 3)
    {
        return Err(error(
            node,
            DiagnosticCode::RankMismatch,
            "convolution input and weights must have rank at least three".to_owned(),
        ));
    }
    let (Some(xs), Some(ws)) = (&x.tensor.shape, &w.tensor.shape) else {
        let mut constraints = Vec::new();
        match (&x.tensor.shape, &w.tensor.shape) {
            (None, Some(shape)) => add_rank_constraint(
                node,
                0,
                shape.len() as u32,
                Some(shape.len() as u32),
                &mut constraints,
            ),
            (Some(shape), None) => add_rank_constraint(
                node,
                1,
                shape.len() as u32,
                Some(shape.len() as u32),
                &mut constraints,
            ),
            (None, None) => {
                add_rank_constraint(node, 0, 3, None, &mut constraints);
                add_rank_constraint(node, 1, 3, None, &mut constraints);
            }
            _ => unreachable!(),
        }
        return Ok((None, constraints));
    };
    if xs.len() < 3 || ws.len() != xs.len() {
        return Err(error(
            node,
            DiagnosticCode::RankMismatch,
            "convolution input and weights must have equal rank of at least three".to_owned(),
        ));
    }
    let rank = xs.len();
    let spatial = rank - 2;
    let layout_attr = attr(node, "layout").or_else(|| attr(node, "data_layout"));
    let layout_name = match layout_attr {
        Some(value) => value.as_str().map(str::to_ascii_uppercase).ok_or_else(|| {
            error(
                node,
                DiagnosticCode::InvalidAttributes,
                "convolution layout must be a string".to_owned(),
            )
        })?,
        None => x
            .tensor
            .layout
            .as_ref()
            .map(|layout| layout.name.to_ascii_uppercase())
            .unwrap_or_else(|| "NCHW".to_owned()),
    };
    let channels_last = matches!(layout_name.as_str(), "NHWC" | "NDHWC" | "NLC");
    if !matches!(
        layout_name.as_str(),
        "NCHW" | "NHWC" | "NCDHW" | "NDHWC" | "NCL" | "NLC"
    ) {
        return Err(error(
            node,
            DiagnosticCode::InvalidAttributes,
            format!("unsupported convolution layout `{layout_name}`"),
        ));
    }
    let (n, c_in, input_spatial) = if channels_last {
        (xs[0].clone(), xs[rank - 1].clone(), &xs[1..rank - 1])
    } else {
        (xs[0].clone(), xs[1].clone(), &xs[2..])
    };
    let out_channels = ws[0].clone();
    let kernel = &ws[2..];
    if kernel.len() != spatial {
        return Err(error(
            node,
            DiagnosticCode::RankMismatch,
            "convolution weight spatial rank does not match data rank".to_owned(),
        ));
    }
    if kernel.iter().any(|dim| dim.known() == Some(0)) {
        return Err(error(
            node,
            DiagnosticCode::ShapeMismatch,
            "convolution kernel dimensions must be positive".to_owned(),
        ));
    }
    let auto_pad = match attr(node, "auto_pad") {
        None => "NOTSET".to_owned(),
        Some(value) => value.as_str().map(str::to_ascii_uppercase).ok_or_else(|| {
            error(
                node,
                DiagnosticCode::InvalidAttributes,
                "convolution auto_pad must be a string".to_owned(),
            )
        })?,
    };
    if !matches!(
        auto_pad.as_str(),
        "NOTSET" | "VALID" | "SAME_UPPER" | "SAME_LOWER"
    ) {
        return Err(error(
            node,
            DiagnosticCode::InvalidAttributes,
            format!("unsupported convolution auto_pad `{auto_pad}`"),
        ));
    }
    if auto_pad != "NOTSET" && attr(node, "pads").is_some() {
        return Err(error(
            node,
            DiagnosticCode::InvalidAttributes,
            "convolution pads cannot be combined with auto_pad".to_owned(),
        ));
    }
    let strides = int_attr_vec(node, "strides")?.unwrap_or_else(|| vec![1; spatial]);
    let dilations = int_attr_vec(node, "dilations")?.unwrap_or_else(|| vec![1; spatial]);
    let pads = if auto_pad == "NOTSET" {
        int_attr_vec(node, "pads")?.unwrap_or_else(|| vec![0; spatial * 2])
    } else {
        vec![0; spatial * 2]
    };
    if strides.len() != spatial || dilations.len() != spatial || pads.len() != spatial * 2 {
        return Err(error(
            node,
            DiagnosticCode::InvalidAttributes,
            "convolution strides/dilations/pads must match spatial rank".to_owned(),
        ));
    }
    if strides.iter().chain(dilations.iter()).any(|v| *v <= 0) || pads.iter().any(|v| *v < 0) {
        return Err(error(
            node,
            DiagnosticCode::InvalidAttributes,
            "convolution strides/dilations must be positive and pads non-negative".to_owned(),
        ));
    }
    let group = match attr(node, "group") {
        None => 1,
        Some(value) => value.as_u64().ok_or_else(|| {
            error(
                node,
                DiagnosticCode::InvalidAttributes,
                "convolution group must be a positive integer".to_owned(),
            )
        })?,
    };
    if group == 0 {
        return Err(error(
            node,
            DiagnosticCode::InvalidAttributes,
            "convolution group must be positive".to_owned(),
        ));
    }
    let grouped_input = product_dim(&[ws[1].clone(), Dim::Known(group)]);
    let mut constraints = Vec::new();
    constrain_equal(
        node,
        c_in.clone(),
        grouped_input,
        "convolution input channels equal weight channels times group",
        &mut constraints,
    )?;
    constraints.push(constraint(
        node,
        "convolution input channels are divisible by group",
        ConstraintKind::Divisible {
            value: c_in,
            divisor: group,
        },
    ));
    constraints.push(constraint(
        node,
        "convolution output channels are divisible by group",
        ConstraintKind::Divisible {
            value: out_channels.clone(),
            divisor: group,
        },
    ));

    let mut out = Vec::with_capacity(rank);
    out.push(n);
    for i in 0..spatial {
        out.push(if auto_pad.starts_with("SAME_") {
            match &input_spatial[i] {
                Dim::Known(value) => {
                    let stride = strides[i] as u64;
                    Dim::Known(value / stride + u64::from(value % stride != 0))
                }
                dim => Dim::Expr(DimExpr::CeilDiv {
                    value: Box::new(dim.clone()),
                    divisor: strides[i] as u64,
                }),
            }
        } else {
            match (&input_spatial[i], &kernel[i]) {
                (Dim::Known(value), Dim::Known(kernel_size)) => {
                    let effective = (kernel_size.saturating_sub(1))
                        .checked_mul(dilations[i] as u64)
                        .and_then(|v| v.checked_add(1));
                    let padded = value
                        .checked_add(pads[i] as u64)
                        .and_then(|v| v.checked_add(pads[i + spatial] as u64));
                    match (effective, padded) {
                        (Some(effective), Some(padded)) => Dim::Known(if padded < effective {
                            0
                        } else {
                            (padded - effective) / strides[i] as u64 + 1
                        }),
                        _ => Dim::Expr(DimExpr::ConvOutput {
                            input: Box::new(input_spatial[i].clone()),
                            kernel: Box::new(kernel[i].clone()),
                            stride: strides[i] as u64,
                            pad_begin: pads[i] as u64,
                            pad_end: pads[i + spatial] as u64,
                            dilation: dilations[i] as u64,
                        }),
                    }
                }
                (dim, kernel_dim) => Dim::Expr(DimExpr::ConvOutput {
                    input: Box::new(dim.clone()),
                    kernel: Box::new(kernel_dim.clone()),
                    stride: strides[i] as u64,
                    pad_begin: pads[i] as u64,
                    pad_end: pads[i + spatial] as u64,
                    dilation: dilations[i] as u64,
                }),
            }
        });
    }
    if channels_last {
        out.push(out_channels);
    } else {
        out.insert(1, out_channels);
    }
    Ok((Some(out), constraints))
}

fn infer_concat(
    node: &Node,
    inputs: &[OperatorInput],
) -> Result<(Option<Vec<Dim>>, Vec<Constraint>), Diagnostic> {
    if inputs.is_empty() {
        return Err(error(
            node,
            DiagnosticCode::InvalidGraph,
            "concat requires at least one input".to_owned(),
        ));
    }
    let known_rank = inputs
        .iter()
        .find_map(|input| input.tensor.shape.as_ref().map(Vec::len));
    if known_rank.is_none() {
        let mut constraints = Vec::new();
        for index in 0..inputs.len() {
            add_rank_constraint(node, index, 1, None, &mut constraints);
        }
        return Ok((None, constraints));
    }
    if let Some(rank) = known_rank {
        let mut constraints = Vec::new();
        for (index, input) in inputs.iter().enumerate() {
            if input.tensor.shape.is_none() {
                add_rank_constraint(
                    node,
                    index,
                    rank as u32,
                    Some(rank as u32),
                    &mut constraints,
                );
            } else if input
                .tensor
                .shape
                .as_ref()
                .is_some_and(|shape| shape.len() != rank)
            {
                return Err(error(
                    node,
                    DiagnosticCode::RankMismatch,
                    "concat inputs must have equal rank".to_owned(),
                ));
            }
        }
        if inputs.iter().any(|input| input.tensor.shape.is_none()) {
            return Ok((None, constraints));
        }
    }
    let Some(mut output) = inputs[0].tensor.shape.clone() else {
        return Ok((None, Vec::new()));
    };
    let axis_raw = int_attr(node, "axis")?.unwrap_or(0);
    let axis = canonical_axis(node, axis_raw, output.len())?;
    let mut axis_dims = vec![output[axis].clone()];
    let mut constraints = Vec::new();
    for input in &inputs[1..] {
        let Some(shape) = &input.tensor.shape else {
            return Ok((None, constraints));
        };
        if shape.len() != output.len() {
            return Err(error(
                node,
                DiagnosticCode::RankMismatch,
                "concat inputs must have equal rank".to_owned(),
            ));
        }
        for i in 0..shape.len() {
            if i == axis {
                axis_dims.push(shape[i].clone());
            } else {
                constrain_equal(
                    node,
                    output[i].clone(),
                    shape[i].clone(),
                    "concat non-axis dimensions match",
                    &mut constraints,
                )?;
            }
        }
    }
    output[axis] = sum_dims(&axis_dims);
    Ok((Some(output), constraints))
}

fn infer_slice(
    node: &Node,
    inputs: &[OperatorInput],
) -> Result<(Option<Vec<Dim>>, Vec<Constraint>), Diagnostic> {
    let source = input(node, inputs, 0)?;
    let starts = list_arg(node, inputs, "starts", 1)?;
    let ends = list_arg(node, inputs, "ends", 2)?;
    let (Some(starts), Some(ends)) = (starts, ends) else {
        if node.inputs.len() < 3 && (attr(node, "starts").is_none() || attr(node, "ends").is_none())
        {
            return Err(error(
                node,
                DiagnosticCode::InvalidAttributes,
                "slice requires starts and ends inputs or attributes".to_owned(),
            ));
        }
        return Ok((
            source
                .tensor
                .shape
                .as_ref()
                .map(|shape| vec![Dim::Unknown; shape.len()]),
            Vec::new(),
        ));
    };
    let axes =
        list_arg(node, inputs, "axes", 3)?.unwrap_or_else(|| (0..starts.len() as i64).collect());
    let steps = list_arg(node, inputs, "steps", 4)?.unwrap_or_else(|| vec![1; starts.len()]);
    if starts.len() != ends.len() || starts.len() != axes.len() || starts.len() != steps.len() {
        return Err(error(
            node,
            DiagnosticCode::InvalidAttributes,
            "slice starts, ends, axes, and steps must have equal lengths".to_owned(),
        ));
    }
    if steps.contains(&0) {
        return Err(error(
            node,
            DiagnosticCode::InvalidAttributes,
            "slice step cannot be zero".to_owned(),
        ));
    }
    let Some(mut output) = source.tensor.shape.clone() else {
        let mut constraints = Vec::new();
        let minimum = axes
            .iter()
            .map(|axis| {
                if *axis < 0 {
                    axis.unsigned_abs()
                } else {
                    *axis as u64 + 1
                }
            })
            .max()
            .unwrap_or(0);
        if minimum > 0 {
            add_rank_constraint(
                node,
                0,
                minimum.min(u32::MAX as u64) as u32,
                None,
                &mut constraints,
            );
        }
        return Ok((None, constraints));
    };
    let mut seen = std::collections::BTreeSet::new();
    for i in 0..starts.len() {
        let axis = canonical_axis(node, axes[i], output.len())?;
        if !seen.insert(axis) {
            return Err(error(
                node,
                DiagnosticCode::InvalidAttributes,
                format!("slice axis {axis} appears more than once"),
            ));
        }
        if let Dim::Known(size) = output[axis] {
            let (start, end) = normalize_slice(
                starts[i] as i128,
                ends[i] as i128,
                steps[i] as i128,
                size as i128,
            );
            let step = steps[i] as i128;
            let len = if step > 0 {
                if end <= start {
                    0
                } else {
                    ((end - start - 1) / step + 1) as u64
                }
            } else if end >= start {
                0
            } else {
                ((start - end - 1) / -step + 1) as u64
            };
            output[axis] = Dim::Known(len);
        } else {
            output[axis] = Dim::Unknown;
        }
    }
    Ok((Some(output), Vec::new()))
}

fn infer_gather(
    node: &Node,
    inputs: &[OperatorInput],
) -> Result<(Option<Vec<Dim>>, Vec<Constraint>), Diagnostic> {
    let data = input(node, inputs, 0)?;
    let indices = input(node, inputs, 1)?;
    if !is_signed_integer_dtype(&indices.tensor.dtype) {
        return Err(error(
            node,
            DiagnosticCode::TypeMismatch,
            "gather indices must have a signed integer dtype".to_owned(),
        ));
    }
    let axis_value = int_attr(node, "axis")?.unwrap_or(0);
    let (Some(data_shape), Some(indices_shape)) = (&data.tensor.shape, &indices.tensor.shape)
    else {
        let mut constraints = Vec::new();
        if data.tensor.shape.is_none() {
            let minimum = if axis_value < 0 {
                axis_value.unsigned_abs()
            } else {
                axis_value as u64 + 1
            };
            add_rank_constraint(
                node,
                0,
                minimum.min(u32::MAX as u64) as u32,
                None,
                &mut constraints,
            );
        } else if let Some(shape) = &data.tensor.shape {
            let _ = canonical_axis(node, axis_value, shape.len())?;
        }
        return Ok((None, constraints));
    };
    let axis = canonical_axis(node, axis_value, data_shape.len())?;
    if let (Some(Dim::Known(size)), Some(constant)) = (
        data_shape.get(axis),
        inputs.get(1).and_then(|i| i.constant.as_ref()),
    ) {
        for value in &constant.values {
            let Some(index) = value.as_i64() else {
                return Err(error(
                    node,
                    DiagnosticCode::InvalidConstant,
                    "gather indices must contain signed integers".to_owned(),
                ));
            };
            if (index as i128) >= (*size as i128) || (index as i128) < -(*size as i128) {
                return Err(error(
                    node,
                    DiagnosticCode::InvalidConstant,
                    format!("gather index {index} is out of bounds for axis length {size}"),
                ));
            }
        }
    }
    let mut output = Vec::with_capacity(data_shape.len() - 1 + indices_shape.len());
    output.extend_from_slice(&data_shape[..axis]);
    output.extend_from_slice(indices_shape);
    output.extend_from_slice(&data_shape[axis + 1..]);
    Ok((Some(output), Vec::new()))
}

fn infer_transpose(
    node: &Node,
    inputs: &[OperatorInput],
) -> Result<(Option<Vec<Dim>>, Vec<Constraint>), Diagnostic> {
    let input = input(node, inputs, 0)?;
    let Some(shape) = &input.tensor.shape else {
        if let Some(value) = attr(node, "perm") {
            let perm = value_i64s(value).ok_or_else(|| {
                error(
                    node,
                    DiagnosticCode::InvalidAttributes,
                    "transpose perm must be an integer array".to_owned(),
                )
            })?;
            let mut seen = std::collections::BTreeSet::new();
            for axis in &perm {
                let normalized = if *axis < 0 {
                    *axis + perm.len() as i64
                } else {
                    *axis
                };
                if normalized < 0 || normalized >= perm.len() as i64 || !seen.insert(normalized) {
                    return Err(error(
                        node,
                        DiagnosticCode::InvalidAttributes,
                        "transpose permutation must be a bijection over input axes".to_owned(),
                    ));
                }
            }
            let mut constraints = Vec::new();
            add_rank_constraint(
                node,
                0,
                perm.len() as u32,
                Some(perm.len() as u32),
                &mut constraints,
            );
            return Ok((Some(vec![Dim::Unknown; perm.len()]), constraints));
        }
        return Ok((None, Vec::new()));
    };
    let perm = match attr(node, "perm") {
        Some(value) => value_i64s(value).ok_or_else(|| {
            error(
                node,
                DiagnosticCode::InvalidAttributes,
                "transpose perm must be an integer array".to_owned(),
            )
        })?,
        None => (0..shape.len() as i64).rev().collect(),
    };
    if perm.len() != shape.len() {
        return Err(error(
            node,
            DiagnosticCode::RankMismatch,
            "transpose permutation length must equal input rank".to_owned(),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut output = Vec::with_capacity(shape.len());
    for axis in perm {
        let axis = canonical_axis(node, axis, shape.len())?;
        if !seen.insert(axis) {
            return Err(error(
                node,
                DiagnosticCode::InvalidAttributes,
                "transpose permutation contains a duplicate axis".to_owned(),
            ));
        }
        output.push(shape[axis].clone());
    }
    Ok((Some(output), Vec::new()))
}

fn infer_reduce(
    node: &Node,
    inputs: &[OperatorInput],
) -> Result<(Option<Vec<Dim>>, Vec<Constraint>), Diagnostic> {
    let source = input(node, inputs, 0)?;
    let provided_axes = list_arg(node, inputs, "axes", 1)?;
    let keepdims = bool_or_int_attr(node, "keepdims")?.unwrap_or(true);
    let noop_empty = bool_attr(node, "noop_with_empty_axes")?.unwrap_or(false);
    let Some(shape) = &source.tensor.shape else {
        let mut constraints = Vec::new();
        if let Some(axes) = provided_axes {
            if noop_empty && axes.is_empty() {
                return Ok((None, constraints));
            }
            let mut seen = std::collections::BTreeSet::new();
            let mut minimum = 0u64;
            for axis in axes {
                if !seen.insert(axis) {
                    return Err(error(
                        node,
                        DiagnosticCode::InvalidAttributes,
                        format!("reduction axis {axis} appears more than once"),
                    ));
                }
                minimum = minimum.max(if axis < 0 {
                    axis.unsigned_abs()
                } else {
                    axis as u64 + 1
                });
            }
            if minimum > 0 {
                add_rank_constraint(
                    node,
                    0,
                    minimum.min(u32::MAX as u64) as u32,
                    None,
                    &mut constraints,
                );
            }
        }
        return Ok((None, constraints));
    };
    let axes = provided_axes.unwrap_or_else(|| (0..shape.len() as i64).collect());
    let mut reduced = std::collections::BTreeSet::new();
    if axes.is_empty() && noop_empty {
        return Ok((Some(shape.clone()), Vec::new()));
    }
    for axis in axes {
        let axis = canonical_axis(node, axis, shape.len())?;
        if !reduced.insert(axis) {
            return Err(error(
                node,
                DiagnosticCode::InvalidAttributes,
                format!("reduction axis {axis} appears more than once"),
            ));
        }
    }
    let output = shape
        .iter()
        .enumerate()
        .filter_map(|(i, dim)| {
            if reduced.contains(&i) {
                keepdims.then_some(Dim::Known(1))
            } else {
                Some(dim.clone())
            }
        })
        .collect();
    Ok((Some(output), Vec::new()))
}

fn infer_layout(
    node: &Node,
    inputs: &[OperatorInput],
    op: &str,
    output_shape: Option<&[Dim]>,
) -> Result<Option<Layout>, Diagnostic> {
    let Some(first) = inputs.first() else {
        return Ok(None);
    };
    let source_layout = first.tensor.layout.as_ref();
    match op {
        "transpose" => {
            let Some(layout) = source_layout else {
                return Ok(None);
            };
            let axes = if let Some(value) = attr(node, "perm") {
                value_i64s(value).ok_or_else(|| {
                    error(
                        node,
                        DiagnosticCode::InvalidAttributes,
                        "transpose perm must be an integer array".to_owned(),
                    )
                })?
            } else if let Some(shape) = &first.tensor.shape {
                (0..shape.len() as i64).rev().collect()
            } else {
                return Ok(None);
            };
            if axes.len() != layout.axis_order.len() {
                return Ok(None);
            }
            let mut order = Vec::with_capacity(axes.len());
            let mut seen = std::collections::BTreeSet::new();
            for axis in axes {
                let normalized = if axis < 0 {
                    axis + layout.axis_order.len() as i64
                } else {
                    axis
                };
                if normalized < 0
                    || normalized >= layout.axis_order.len() as i64
                    || !seen.insert(normalized)
                {
                    return Err(error(
                        node,
                        DiagnosticCode::InvalidAttributes,
                        "transpose permutation must be a bijection over layout axes".to_owned(),
                    ));
                }
                order.push(layout.axis_order[normalized as usize].clone());
            }
            Ok(Some(Layout {
                name: layout.name.clone(),
                axis_order: order,
            }))
        }
        "slice" => Ok(source_layout.cloned()),
        "conv" | "convolution" => {
            if let Some(layout) = source_layout {
                return Ok(Some(layout.clone()));
            }
            let rank = output_shape.map(<[Dim]>::len).unwrap_or(0);
            let declared = attr(node, "layout").or_else(|| attr(node, "data_layout"));
            let Some(name) = declared.and_then(Value::as_str) else {
                return Ok(None);
            };
            let upper = name.to_ascii_uppercase();
            let channels_last = matches!(upper.as_str(), "NHWC" | "NDHWC" | "NLC");
            let mut axes = Vec::with_capacity(rank);
            if channels_last {
                axes.push("N".to_owned());
                for i in 0..rank.saturating_sub(2) {
                    axes.push(format!("S{i}"));
                }
                axes.push("C".to_owned());
            } else {
                axes.push("N".to_owned());
                axes.push("C".to_owned());
                for i in 0..rank.saturating_sub(2) {
                    axes.push(format!("S{i}"));
                }
            }
            Ok(Some(Layout {
                name: upper,
                axis_order: axes,
            }))
        }
        "concat" | "concatenate" => {
            if inputs
                .iter()
                .all(|input| input.tensor.layout.as_ref() == source_layout)
            {
                Ok(source_layout.cloned())
            } else {
                Ok(None)
            }
        }
        "reshape" => {
            if matches!((first.tensor.shape.as_deref(), output_shape), (Some(input), Some(output)) if input == output)
            {
                Ok(source_layout.cloned())
            } else {
                Ok(None)
            }
        }
        "broadcast" | "add" | "sub" | "mul" | "div" | "pow" | "maximum" | "minimum" | "equal"
        | "greater" | "less" | "and" | "or" => {
            let same_layout = inputs
                .iter()
                .all(|input| input.tensor.layout.as_ref() == source_layout);
            let same_shape = inputs
                .iter()
                .all(|input| input.tensor.shape.as_deref() == output_shape);
            if same_layout && same_shape {
                Ok(source_layout.cloned())
            } else {
                Ok(None)
            }
        }
        "reduce" | "reducesum" | "reducemean" | "reducemax" | "reducemin" | "reduceprod"
        | "reducel2" => {
            let Some(layout) = source_layout else {
                return Ok(None);
            };
            let Some(shape) = &first.tensor.shape else {
                return Ok(None);
            };
            if layout.axis_order.len() != shape.len() {
                return Ok(None);
            }
            let axes = list_arg(node, inputs, "axes", 1)?
                .unwrap_or_else(|| (0..shape.len() as i64).collect());
            let keepdims = bool_or_int_attr(node, "keepdims")?.unwrap_or(true);
            if keepdims {
                return Ok(Some(layout.clone()));
            }
            let reduced: Result<std::collections::BTreeSet<usize>, Diagnostic> = axes
                .into_iter()
                .map(|axis| canonical_axis(node, axis, shape.len()))
                .collect();
            let reduced = reduced?;
            let axis_order = layout
                .axis_order
                .iter()
                .enumerate()
                .filter_map(|(axis, label)| (!reduced.contains(&axis)).then_some(label.clone()))
                .collect();
            Ok(Some(Layout {
                name: layout.name.clone(),
                axis_order,
            }))
        }
        _ => Ok(None),
    }
}

fn broadcast_shapes(
    node: &Node,
    left: &[Dim],
    right: &[Dim],
    constraints: &mut Vec<Constraint>,
) -> Result<Vec<Dim>, Diagnostic> {
    let rank = left.len().max(right.len());
    let mut output = vec![Dim::Known(1); rank];
    for offset in 0..rank {
        let a = left
            .len()
            .checked_sub(offset + 1)
            .and_then(|i| left.get(i))
            .cloned()
            .unwrap_or(Dim::Known(1));
        let b = right
            .len()
            .checked_sub(offset + 1)
            .and_then(|i| right.get(i))
            .cloned()
            .unwrap_or(Dim::Known(1));
        output[rank - offset - 1] = broadcast_dim(node, a, b, constraints)?;
    }
    Ok(output)
}

fn constrain_equal(
    node: &Node,
    left: Dim,
    right: Dim,
    rule: &str,
    constraints: &mut Vec<Constraint>,
) -> Result<(), Diagnostic> {
    match (&left, &right) {
        (Dim::Known(a), Dim::Known(b)) if a != b => Err(error(
            node,
            DiagnosticCode::ShapeMismatch,
            format!("{rule}: dimensions {a} and {b} differ"),
        )),
        _ if same_proven_dim(&left, &right) => Ok(()),
        _ => {
            constraints.push(constraint(
                node,
                rule,
                ConstraintKind::Equal { left, right },
            ));
            Ok(())
        }
    }
}

fn product_dim(dims: &[Dim]) -> Dim {
    let mut known = 1u64;
    let mut symbolic = Vec::new();
    for dim in dims {
        match dim {
            Dim::Known(v) => {
                if let Some(product) = known.checked_mul(*v) {
                    known = product;
                } else {
                    symbolic.push(dim.clone());
                }
            }
            _ => symbolic.push(dim.clone()),
        }
    }
    if symbolic.is_empty() {
        Dim::Known(known)
    } else {
        if known != 1 {
            symbolic.insert(0, Dim::Known(known));
        }
        Dim::Expr(DimExpr::Product { factors: symbolic })
    }
}

fn sum_dims(dims: &[Dim]) -> Dim {
    let mut sum = 0u64;
    for dim in dims {
        let Some(value) = dim.known() else {
            return Dim::Expr(DimExpr::Sum {
                terms: dims.to_vec(),
            });
        };
        let Some(next) = sum.checked_add(value) else {
            return Dim::Expr(DimExpr::Sum {
                terms: dims.to_vec(),
            });
        };
        sum = next;
    }
    Dim::Known(sum)
}

fn normalize_slice(start: i128, end: i128, step: i128, size: i128) -> (i128, i128) {
    let clamp_pos = |v: i128| {
        if v < 0 {
            (v + size).clamp(0, size)
        } else {
            v.clamp(0, size)
        }
    };
    if step > 0 {
        (clamp_pos(start), clamp_pos(end))
    } else {
        let norm = |v: i128| {
            if v < 0 {
                (v + size).clamp(-1, size - 1)
            } else {
                v.clamp(-1, size - 1)
            }
        };
        (norm(start), norm(end))
    }
}

fn input<'a>(
    node: &Node,
    inputs: &'a [OperatorInput],
    index: usize,
) -> Result<&'a OperatorInput, Diagnostic> {
    inputs.get(index).ok_or_else(|| {
        error(
            node,
            DiagnosticCode::InvalidGraph,
            format!("operator requires input at position {index}"),
        )
    })
}

fn attr<'a>(node: &'a Node, name: &str) -> Option<&'a Value> {
    node.attributes.get(name)
}

fn bool_attr(node: &Node, name: &str) -> Result<Option<bool>, Diagnostic> {
    match attr(node, name) {
        None => Ok(None),
        Some(value) => value.as_bool().map(Some).ok_or_else(|| {
            error(
                node,
                DiagnosticCode::InvalidAttributes,
                format!("attribute `{name}` must be a boolean"),
            )
        }),
    }
}

fn bool_or_int_attr(node: &Node, name: &str) -> Result<Option<bool>, Diagnostic> {
    match attr(node, name) {
        None => Ok(None),
        Some(value) if value.as_bool().is_some() => Ok(value.as_bool()),
        Some(value) if matches!(value.as_i64(), Some(0 | 1)) => Ok(value.as_i64().map(|v| v != 0)),
        Some(_) => Err(error(
            node,
            DiagnosticCode::InvalidAttributes,
            format!("attribute `{name}` must be boolean or 0/1"),
        )),
    }
}

fn int_attr(node: &Node, name: &str) -> Result<Option<i64>, Diagnostic> {
    match attr(node, name) {
        None => Ok(None),
        Some(value) => value.as_i64().map(Some).ok_or_else(|| {
            error(
                node,
                DiagnosticCode::InvalidAttributes,
                format!("attribute `{name}` must be an integer"),
            )
        }),
    }
}

fn value_i64s(value: &Value) -> Option<Vec<i64>> {
    value.as_array()?.iter().map(Value::as_i64).collect()
}

fn int_attr_vec(node: &Node, name: &str) -> Result<Option<Vec<i64>>, Diagnostic> {
    match attr(node, name) {
        None => Ok(None),
        Some(value) => value_i64s(value).map(Some).ok_or_else(|| {
            error(
                node,
                DiagnosticCode::InvalidAttributes,
                format!("attribute `{name}` must be an integer array"),
            )
        }),
    }
}

fn list_arg(
    node: &Node,
    inputs: &[OperatorInput],
    name: &str,
    input_index: usize,
) -> Result<Option<Vec<i64>>, Diagnostic> {
    if let Some(value) = attr(node, name) {
        return value_i64s(value).map(Some).ok_or_else(|| {
            error(
                node,
                DiagnosticCode::InvalidAttributes,
                format!("attribute `{name}` must be an integer array"),
            )
        });
    }
    let Some(constant) = inputs
        .get(input_index)
        .and_then(|input| input.constant.as_ref())
    else {
        return Ok(None);
    };
    if !is_integer_dtype(&constant.dtype) {
        return Err(error(
            node,
            DiagnosticCode::InvalidConstant,
            format!("constant input `{name}` must have an integer dtype"),
        ));
    }
    constant
        .values
        .iter()
        .map(Value::as_i64)
        .collect::<Option<Vec<_>>>()
        .map(Some)
        .ok_or_else(|| {
            error(
                node,
                DiagnosticCode::InvalidConstant,
                format!("constant input `{name}` must contain signed integers"),
            )
        })
}

fn is_integer_dtype(dtype: &DType) -> bool {
    matches!(
        dtype,
        DType::I8
            | DType::I16
            | DType::I32
            | DType::I64
            | DType::U8
            | DType::U16
            | DType::U32
            | DType::U64
    )
}

fn is_signed_integer_dtype(dtype: &DType) -> bool {
    matches!(dtype, DType::I8 | DType::I16 | DType::I32 | DType::I64)
}

fn same_proven_dim(left: &Dim, right: &Dim) -> bool {
    match (left, right) {
        (Dim::Known(a), Dim::Known(b)) => a == b,
        (Dim::Symbol(a), Dim::Symbol(b)) => a == b,
        (Dim::Expr(a), Dim::Expr(b)) => a == b,
        _ => false,
    }
}

fn add_rank_constraint(
    node: &Node,
    input_index: usize,
    min: u32,
    max: Option<u32>,
    constraints: &mut Vec<Constraint>,
) {
    if let Some(value) = node.inputs.get(input_index) {
        constraints.push(constraint(
            node,
            "operator input rank requirement",
            ConstraintKind::Rank {
                value: value.clone(),
                min,
                max,
            },
        ));
    }
}

fn canonical_axis(node: &Node, axis: i64, rank: usize) -> Result<usize, Diagnostic> {
    let normalized = if axis < 0 { axis + rank as i64 } else { axis };
    if normalized < 0 || normalized >= rank as i64 {
        Err(error(
            node,
            DiagnosticCode::InvalidAttributes,
            format!("axis {axis} is outside rank {rank}"),
        ))
    } else {
        Ok(normalized as usize)
    }
}

fn constraint(node: &Node, rule: &str, kind: ConstraintKind) -> Constraint {
    Constraint {
        kind,
        provenance: Provenance {
            node: Some(node.name.clone()),
            op: Some(node.op.clone()),
            rule: rule.to_owned(),
        },
    }
}

fn error(node: &Node, code: DiagnosticCode, message: String) -> Diagnostic {
    Diagnostic::new(code, Some(node.name.clone()), message)
}
