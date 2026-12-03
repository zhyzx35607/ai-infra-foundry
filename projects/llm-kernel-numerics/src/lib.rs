use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DType {
    F16,
    Bf16,
    F32,
    F64,
    I8,
    I4,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Operation {
    Reduction {
        shape: Vec<u64>,
        dtype: DType,
        accumulator: Option<DType>,
        order: ReductionOrder,
        input_abs_max: Option<f64>,
        cancellation_ratio: Option<f64>,
    },
    Normalization {
        shape: Vec<u64>,
        dtype: DType,
        accumulator: Option<DType>,
        epsilon: f64,
        input_abs_max: Option<f64>,
    },
    AttentionScores {
        batch: u64,
        heads: u64,
        query_tokens: u64,
        key_tokens: u64,
        head_dim: u64,
        input_dtype: DType,
        accumulator: Option<DType>,
        scale: Option<f64>,
        qk_abs_max: Option<f64>,
    },
    QuantizedTensor {
        shape: Vec<u64>,
        source_dtype: DType,
        bits: u8,
        scale: f64,
        zero_point: i32,
        input_abs_max: Option<f64>,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReductionOrder {
    Sequential,
    Pairwise,
    Tree,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Plan {
    pub name: String,
    pub operations: Vec<Operation>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub operation: usize,
    pub kind: String,
    pub severity: String,
    pub estimate: Option<f64>,
    pub message: String,
    pub assumption: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct OperationReport {
    pub operation: usize,
    pub findings: Vec<Finding>,
    pub reduction_bounds: Option<ReductionBounds>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ReductionBounds {
    pub sequential: Option<f64>,
    pub pairwise: Option<f64>,
    pub tree: Option<f64>,
    pub selected_order: ReductionOrder,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub name: String,
    pub operations: Vec<OperationReport>,
    pub summary: Summary,
}

#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub operation_count: usize,
    pub finding_count: usize,
    pub high_risk_count: usize,
    pub unknown_count: usize,
    pub invalid_count: usize,
}

const MAX_ELEMENTS: u128 = 1_000_000_000_000;

fn dtype(dtype: DType) -> (u32, f64, f64) {
    match dtype {
        DType::F16 => (11, 6.103515625e-5, 65504.0),
        DType::Bf16 => (8, 1.1754943508222875e-38, 3.3895313892515355e38),
        DType::F32 => (24, f32::MIN_POSITIVE as f64, f32::MAX as f64),
        DType::F64 => (53, f64::MIN_POSITIVE, f64::MAX),
        DType::I8 => (8, 1.0, 127.0),
        DType::I4 => (4, 1.0, 7.0),
    }
}
fn unit_roundoff(d: DType) -> f64 {
    2.0_f64.powi(-(dtype(d).0 as i32))
}
fn gamma(n: u128, u: f64) -> Option<f64> {
    let x = (n as f64) * u;
    (x.is_finite() && x < 1.0).then_some(x / (1.0 - x))
}
fn count(shape: &[u64]) -> Result<u128, String> {
    if shape.is_empty() {
        return Err("shape must have at least one dimension".into());
    }
    let mut n = 1u128;
    for &d in shape {
        if d == 0 {
            return Err("zero dimension is unsupported".into());
        }
        n = n
            .checked_mul(d as u128)
            .ok_or_else(|| "element count overflow".to_string())?;
        if n > MAX_ELEMENTS {
            return Err("element count exceeds analysis limit".into());
        }
    }
    Ok(n)
}
fn severity(value: Option<f64>) -> &'static str {
    match value {
        None => "unknown",
        Some(v) if v >= 0.1 => "high",
        Some(v) if v >= 1e-3 => "medium",
        _ => "low",
    }
}
fn finding(
    index: usize,
    kind: &str,
    value: Option<f64>,
    message: String,
    assumption: &str,
) -> Finding {
    Finding {
        operation: index,
        kind: kind.into(),
        severity: severity(value).into(),
        estimate: value,
        message,
        assumption: assumption.into(),
    }
}

pub fn analyze(plan: &Plan) -> Report {
    let mut reports = Vec::new();
    for (i, op) in plan.operations.iter().enumerate() {
        let mut findings = Vec::new();
        let mut bounds = None;
        match op {
            Operation::Reduction {
                shape,
                dtype: d,
                accumulator,
                order,
                input_abs_max,
                cancellation_ratio,
            } => match count(shape) {
                Err(e) => findings.push(finding(
                    i,
                    "invalid_shape",
                    None,
                    e,
                    "Shape rejected before numeric estimates.",
                )),
                Ok(n) => {
                    let a = accumulator.unwrap_or(*d);
                    let u = unit_roundoff(a);
                    let seq = gamma(n.saturating_sub(1), u);
                    let depth = (u128::BITS - n.saturating_sub(1).leading_zeros()) as u128;
                    let pair = gamma(depth, u);
                    let tree = pair;
                    bounds = Some(ReductionBounds {
                        sequential: seq,
                        pairwise: pair,
                        tree,
                        selected_order: *order,
                    });
                    findings.push(finding(i,"reduction_order_error",match order { ReductionOrder::Sequential=>seq, ReductionOrder::Pairwise=>pair, ReductionOrder::Tree=>tree },format!("Selected {order:?} accumulation; sequential/pairwise/tree relative bounds are {seq:?}/{pair:?}/{tree:?}."),"Standard floating-point model |fl(a op b)-(a op b)| <= u|a op b|; no overflow or subnormal terms assumed."));
                    if let Some(r) = cancellation_ratio {
                        if !r.is_finite() || *r <= 0.0 || *r > 1.0 {
                            findings.push(finding(
                                i,
                                "unknown_cancellation",
                                None,
                                "cancellation_ratio must be finite and in (0, 1].".into(),
                                "Invalid ratio rejected.",
                            ));
                        } else {
                            let amplified = seq.map(|v| v / r);
                            findings.push(finding(i,"cancellation",amplified,format!("Conditioning amplifies the summation bound by approximately 1/{r}."),"Cancellation ratio is |sum(x)|/sum(|x|); omitted if unknown."));
                        }
                    }
                    if let Some(x) = input_abs_max {
                        let max = dtype(a).2;
                        let total = x.abs() * (n as f64);
                        let risk = if total > max {
                            Some(total / max)
                        } else {
                            Some(total / max * unit_roundoff(a))
                        };
                        findings.push(finding(i,"overflow",risk,format!("Worst-case absolute sum bound is {total:e}; accumulator maximum is {max:e}."),"All inputs may share the declared maximum magnitude and sign."));
                    }
                    if seq.is_none() {
                        findings.push(finding(i,"precision_unknown",None,"The standard relative-error bound is unbounded for this reduction length and accumulator.".into(),"gamma(nu) is undefined when nu >= 1."));
                    }
                }
            },
            Operation::Normalization {
                shape,
                dtype: d,
                accumulator,
                epsilon,
                input_abs_max,
            } => match count(shape) {
                Err(e) => findings.push(finding(
                    i,
                    "invalid_shape",
                    None,
                    e,
                    "Shape rejected before numeric estimates.",
                )),
                Ok(n) => {
                    let a = accumulator.unwrap_or(*d);
                    let g = gamma(n, unit_roundoff(a));
                    findings.push(finding(i,"normalization_reduction",g,format!("Mean/variance reduction over up to {n} values has relative rounding bound {g:?}."),"One-pass reduction model; real implementations may use centered two-pass variance."));
                    let eps = if epsilon.is_finite() && *epsilon > 0.0 {
                        *epsilon
                    } else {
                        findings.push(finding(
                            i,
                            "invalid_epsilon",
                            None,
                            "epsilon must be finite and positive.".into(),
                            "Invalid epsilon rejected.",
                        ));
                        0.0
                    };
                    if eps > 0.0 {
                        let tiny = dtype(a).1;
                        findings.push(finding(i,"epsilon_range",Some(if eps<tiny {tiny/eps}else{unit_roundoff(a)}),format!("epsilon={eps:e}; accumulator normal minimum={tiny:e}."),"Does not model flush-to-zero modes; subnormal support varies by device."));
                    }
                    if let Some(x) = input_abs_max {
                        let rms = x.abs();
                        findings.push(finding(i,"normalization_range",Some(rms/dtype(a).2),format!("Input magnitude bound {rms:e} compared with accumulator maximum {:e}.",dtype(a).2),"Input bound supplied; normalized output depends on epsilon and distribution."));
                    }
                }
            },
            Operation::AttentionScores {
                batch,
                heads,
                query_tokens,
                key_tokens,
                head_dim,
                input_dtype,
                accumulator,
                scale,
                qk_abs_max,
            } => {
                let dims = [*batch, *heads, *query_tokens, *key_tokens, *head_dim];
                let mut invalid = None;
                let mut n = 1u128;
                for d in dims {
                    if d == 0 {
                        invalid = Some("attention dimensions must be nonzero".to_string());
                        break;
                    }
                    n = n.saturating_mul(d as u128);
                    if n > MAX_ELEMENTS {
                        invalid = Some("attention element product exceeds analysis limit".into());
                        break;
                    }
                }
                if let Some(e) = invalid {
                    findings.push(finding(
                        i,
                        "invalid_shape",
                        None,
                        e,
                        "Attention dimensions checked using a fixed element-count cap.",
                    ));
                } else {
                    let acc = accumulator.unwrap_or(*input_dtype);
                    let scale = scale.unwrap_or(1.0 / (*head_dim as f64).sqrt());
                    if !scale.is_finite() || scale <= 0.0 {
                        findings.push(finding(
                            i,
                            "invalid_scale",
                            None,
                            "attention scale must be finite and positive.".into(),
                            "Invalid scale rejected.",
                        ));
                    }
                    let max = dtype(acc).2;
                    let score = qk_abs_max.map(|x| x.abs() * (*head_dim as f64) * scale.abs());
                    findings.push(finding(i,"softmax_range",score.map(|x|x/max),format!("Scaled score magnitude upper bound is {:?}; accumulator maximum is {max:e}.",score),"qk_abs_max bounds each product term; absolute sum bound assumes aligned signs."));
                    let low = dtype(acc).1;
                    let gap = score.map(|x| 2.0 * x);
                    let exp_underflow = gap.map(|x| (-x).exp() < low);
                    findings.push(finding(i,"softmax_underflow",exp_underflow.map(|v|if v {1.0}else{0.0}),format!("For an extreme score gap of {gap:?}, exp(-gap) may fall below normal minimum {low:e}."),"Softmax subtracts the maximum before exponentiation; gap bound is twice score magnitude."));
                    findings.push(finding(
                        i,
                        "dot_product_precision",
                        gamma((*head_dim).saturating_sub(1) as u128, unit_roundoff(acc)),
                        format!("QK dot product reduction length is {head_dim}."),
                        "Standard dot-product summation bound; products treated as exact.",
                    ));
                }
            }
            Operation::QuantizedTensor {
                shape,
                source_dtype,
                bits,
                scale,
                zero_point,
                input_abs_max,
            } => {
                match count(shape) {
                    Err(e) => findings.push(finding(
                        i,
                        "invalid_shape",
                        None,
                        e,
                        "Shape rejected before numeric estimates.",
                    )),
                    Ok(n) => {
                        if !matches!(bits, 4 | 8) {
                            findings.push(finding(
                                i,
                                "invalid_quantization",
                                None,
                                "only symmetric 4-bit and 8-bit integer ranges are modeled.".into(),
                                "Quantization bit width outside supported formats.",
                            ));
                        }
                        if !scale.is_finite() || *scale <= 0.0 {
                            findings.push(finding(
                                i,
                                "invalid_quantization",
                                None,
                                "scale must be finite and positive.".into(),
                                "Invalid scale rejected.",
                            ));
                        } else if matches!(bits, 4 | 8) {
                            let qmax = (1i32 << (*bits - 1)) - 1;
                            let qmin = -(1i32 << (*bits - 1));
                            let error = scale / 2.0;
                            let srcmax = dtype(*source_dtype).2;
                            findings.push(finding(i,"quantization_error",Some(error/srcmax),format!("Nearest rounding absolute error <= {error:e}; representable integer range [{qmin}, {qmax}]."),"Uniform affine quantization with round-to-nearest; clipping excluded from error bound."));
                            if let Some(x) = input_abs_max {
                                let real_low = (qmin - *zero_point) as f64 * scale;
                                let real_high = (qmax - *zero_point) as f64 * scale;
                                let clipping = if x.abs() > real_high.abs().min(real_low.abs()) {
                                    1.0
                                } else {
                                    0.0
                                };
                                findings.push(finding(i,"quantization_clipping",Some(clipping),format!("Declared magnitude {x:e}; representable real interval [{real_low:e}, {real_high:e}]."),"Magnitude-only bound conservatively flags clipping if either endpoint magnitude is exceeded."));
                            }
                            findings.push(finding(i,"quantized_intermediate_accumulation",gamma(n,unit_roundoff(*source_dtype)),format!("{n} quantized values dequantized or accumulated in source dtype."),"Assumes conversion to source dtype before reduction."));
                        }
                    }
                }
            }
        }
        reports.push(OperationReport {
            operation: i,
            findings,
            reduction_bounds: bounds,
        });
    }
    let all: Vec<&Finding> = reports.iter().flat_map(|r| r.findings.iter()).collect();
    let summary = Summary {
        operation_count: reports.len(),
        finding_count: all.len(),
        high_risk_count: all.iter().filter(|f| f.severity == "high").count(),
        unknown_count: all.iter().filter(|f| f.severity == "unknown").count(),
        invalid_count: all
            .iter()
            .filter(|f| f.kind.starts_with("invalid_"))
            .count(),
    };
    Report {
        schema_version: 1,
        name: plan.name.clone(),
        operations: reports,
        summary,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn analytic_bounds_and_invalid_shape_are_bounded() {
        let plan = Plan {
            name: "fixture".into(),
            operations: vec![
                Operation::Reduction {
                    shape: vec![8],
                    dtype: DType::F32,
                    accumulator: None,
                    order: ReductionOrder::Pairwise,
                    input_abs_max: Some(1.0),
                    cancellation_ratio: None,
                },
                Operation::QuantizedTensor {
                    shape: vec![0, 4],
                    source_dtype: DType::F32,
                    bits: 8,
                    scale: 0.1,
                    zero_point: 0,
                    input_abs_max: None,
                },
            ],
        };
        let r = analyze(&plan);
        let b = r.operations[0].reduction_bounds.as_ref().unwrap();
        assert_eq!(
            b.pairwise,
            Some(gamma(3, unit_roundoff(DType::F32)).unwrap())
        );
        assert!(b.pairwise.unwrap() < b.sequential.unwrap());
        assert_eq!(r.summary.invalid_count, 1);
        assert_eq!(r.operations[1].findings[0].kind, "invalid_shape");
    }
    #[test]
    fn fp16_exponential_range_and_quant_error_are_explicit() {
        let plan = Plan {
            name: "numeric".into(),
            operations: vec![
                Operation::AttentionScores {
                    batch: 1,
                    heads: 1,
                    query_tokens: 2,
                    key_tokens: 2,
                    head_dim: 64,
                    input_dtype: DType::F16,
                    accumulator: Some(DType::F16),
                    scale: Some(1.0),
                    qk_abs_max: Some(20.0),
                },
                Operation::QuantizedTensor {
                    shape: vec![16],
                    source_dtype: DType::F32,
                    bits: 8,
                    scale: 0.25,
                    zero_point: 0,
                    input_abs_max: Some(1.0),
                },
            ],
        };
        let r = analyze(&plan);
        assert_eq!(
            r.operations[1].findings[0].estimate,
            Some(0.125 / f32::MAX as f64)
        );
        assert!(r.operations[0]
            .findings
            .iter()
            .any(|f| f.kind == "softmax_underflow" && f.estimate == Some(1.0)));
    }
}
