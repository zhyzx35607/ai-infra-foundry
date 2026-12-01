use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Normalization { None, LayerNorm, RmsNorm }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Activation { None, Gelu, Silu, Tanh }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout { Contiguous, Strided }

#[derive(Clone, Debug)]
pub struct Tensor { pub rows: usize, pub cols: usize, pub data: Vec<f32> }
impl Tensor {
    pub fn new(rows: usize, cols: usize, data: Vec<f32>) -> Result<Self, String> {
        if rows.checked_mul(cols) != Some(data.len()) { return Err("tensor dimensions do not match data length".into()); }
        if rows > 0 && cols == 0 { return Err("tensor width must be positive".into()); }
        if data.iter().any(|value| !value.is_finite()) { return Err("tensor values must be finite".into()); }
        Ok(Self { rows, cols, data })
    }
}

#[derive(Clone, Debug)]
pub struct Pipeline { pub normalization: Normalization, pub activation: Activation, pub epsilon: f32, pub scale: Vec<f32>, pub bias: Vec<f32> }
impl Pipeline {
    pub fn validate(&self, cols: usize) -> Result<(), String> {
        if cols == 0 { return Err("tensor width must be positive".into()); }
        if !self.epsilon.is_finite() || self.epsilon <= 0.0 { return Err("epsilon must be finite and positive".into()); }
        if self.normalization != Normalization::None && self.scale.len() != cols { return Err("scale length must equal tensor width".into()); }
        if self.normalization == Normalization::LayerNorm && self.bias.len() != cols { return Err("layer norm bias length must equal tensor width".into()); }
        if self.scale.iter().chain(&self.bias).any(|value| !value.is_finite()) { return Err("weights must be finite".into()); }
        Ok(())
    }
}

fn activate(value: f32, activation: Activation) -> f32 {
    match activation {
        Activation::None => value,
        Activation::Gelu => 0.5 * value * (1.0 + (0.797_884_6 * (value + 0.044_715 * value.powi(3))).tanh()),
        Activation::Silu => value / (1.0 + (-value).exp()),
        Activation::Tanh => value.tanh(),
    }
}

fn normalized_value(value: f32, i: usize, mean: f32, inv_std: f32, p: &Pipeline) -> f32 {
    if p.normalization == Normalization::None { value }
    else { (value - mean) * inv_std * p.scale[i] + if p.normalization == Normalization::LayerNorm { p.bias[i] } else { 0.0 } }
}

fn row_moments(row: &[f32], p: &Pipeline) -> (f32, f32) {
    let mean = if p.normalization == Normalization::LayerNorm { row.iter().map(|&x| x as f64).sum::<f64>() as f32 / row.len() as f32 } else { 0.0 };
    let variance = if p.normalization == Normalization::LayerNorm {
        row.iter().map(|&x| ((x - mean) as f64).powi(2)).sum::<f64>() as f32 / row.len() as f32
    } else {
        row.iter().map(|&x| (x as f64).powi(2)).sum::<f64>() as f32 / row.len() as f32
    };
    (mean, 1.0 / (variance + p.epsilon).sqrt())
}

/// Materialized reference: computes normalized values before applying activation.
pub fn reference(input: &Tensor, p: &Pipeline) -> Result<Tensor, String> {
    p.validate(input.cols)?;
    let mut normalized = Vec::with_capacity(input.data.len());
    for row in input.data.chunks(input.cols) {
        let (mean, inv_std) = row_moments(row, p);
        normalized.extend(row.iter().enumerate().map(|(i, &x)| normalized_value(x, i, mean, inv_std, p)));
    }
    let data = normalized.into_iter().map(|x| activate(x, p.activation)).collect();
    Tensor::new(input.rows, input.cols, data)
}

#[derive(Clone, Debug, Serialize)]
pub struct Dispatch { pub kernel: String, pub fallback_reason: Option<String> }

/// The fused baseline handles contiguous rows up to 4096 columns. Other layouts
/// and larger rows take the reference path to avoid unbounded row workspaces.
pub fn dispatch(layout: Layout, cols: usize) -> Dispatch {
    if layout != Layout::Contiguous {
        Dispatch { kernel: "reference_fallback".into(), fallback_reason: Some("strided layout is unsupported by the fused CPU kernel".into()) }
    } else if cols > 4096 {
        Dispatch { kernel: "reference_fallback".into(), fallback_reason: Some("row width exceeds fused CPU kernel limit of 4096".into()) }
    } else {
        Dispatch { kernel: "fused_row_f32".into(), fallback_reason: None }
    }
}

/// One-pass fused row kernel, with a safe reference fallback for unsupported configurations.
pub fn fused(input: &Tensor, p: &Pipeline, layout: Layout) -> Result<(Tensor, Dispatch), String> {
    p.validate(input.cols)?;
    let choice = dispatch(layout, input.cols);
    if choice.fallback_reason.is_some() { return Ok((reference(input, p)?, choice)); }
    let mut output = Vec::with_capacity(input.data.len());
    for row in input.data.chunks(input.cols) {
        let (mean, inv_std) = row_moments(row, p);
        for (i, &value) in row.iter().enumerate() { output.push(activate(normalized_value(value, i, mean, inv_std, p), p.activation)); }
    }
    Ok((Tensor::new(input.rows, input.cols, output)?, choice))
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct ErrorStats { pub max_absolute: f32, pub mean_absolute: f64, pub max_relative: f32, pub mean_relative: f64 }
pub fn compare(reference: &Tensor, candidate: &Tensor) -> Result<ErrorStats, String> {
    if reference.rows != candidate.rows || reference.cols != candidate.cols { return Err("output shapes differ".into()); }
    let mut max_absolute: f32 = 0.0;
    let mut max_relative: f32 = 0.0;
    let mut sum_absolute = 0.0_f64;
    let mut sum_relative = 0.0_f64;
    for (&expected, &actual) in reference.data.iter().zip(&candidate.data) {
        let absolute = (expected - actual).abs();
        let relative = absolute / expected.abs().max(1e-12);
        max_absolute = max_absolute.max(absolute);
        max_relative = max_relative.max(relative);
        sum_absolute += absolute as f64;
        sum_relative += relative as f64;
    }
    let count = reference.data.len().max(1) as f64;
    Ok(ErrorStats { max_absolute, mean_absolute: sum_absolute / count, max_relative, mean_relative: sum_relative / count })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fused_matches_reference_and_dispatches_unsupported_shapes_safely() {
        let input = Tensor::new(2, 3, vec![1., -2., 3., 4., 0., -1.]).unwrap();
        let pipeline = Pipeline { normalization: Normalization::LayerNorm, activation: Activation::Silu, epsilon: 1e-5, scale: vec![1., 0.5, 2.], bias: vec![0., 1., -1.] };
        let expected = reference(&input, &pipeline).unwrap();
        let (actual, selected) = fused(&input, &pipeline, Layout::Contiguous).unwrap();
        assert_eq!((actual.rows, actual.cols), (2, 3));
        assert!(compare(&expected, &actual).unwrap().max_absolute < 1e-6);
        assert_eq!(selected.kernel, "fused_row_f32");
        assert!(dispatch(Layout::Contiguous, 4097).fallback_reason.is_some());
        assert!(fused(&input, &pipeline, Layout::Strided).unwrap().1.fallback_reason.is_some());
    }

    #[test]
    fn rejects_invalid_dimensions_and_non_finite_values() {
        assert!(Tensor::new(1, 0, vec![]).is_err());
        assert!(Tensor::new(1, 1, vec![f32::NAN]).is_err());
        assert!(Tensor::new(2, 2, vec![0.]).is_err());
    }
}
