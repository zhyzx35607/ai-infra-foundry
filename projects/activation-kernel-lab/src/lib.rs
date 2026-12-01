use serde::Serialize;
use std::fmt;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Normalization { None, LayerNorm, RmsNorm }
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Activation { None, Gelu, Silu, Tanh }
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout { Contiguous, Strided }

#[derive(Clone, Debug)]
pub struct Tensor { pub rows: usize, pub cols: usize, pub data: Vec<f32> }
impl Tensor {
    pub fn new(rows: usize, cols: usize, data: Vec<f32>) -> Result<Self, String> {
        if rows.checked_mul(cols) != Some(data.len()) { return Err("tensor dimensions do not match data length".into()); }
        Ok(Self { rows, cols, data })
    }
}

#[derive(Clone, Debug)]
pub struct Pipeline {
    pub normalization: Normalization, pub activation: Activation, pub epsilon: f32,
    pub scale: Vec<f32>, pub bias: Vec<f32>,
}
impl Pipeline {
    pub fn validate(&self, cols: usize) -> Result<(), String> {
        if !self.epsilon.is_finite() || self.epsilon <= 0.0 { return Err("epsilon must be finite and positive".into()); }
        if self.normalization != Normalization::None && self.scale.len() != cols { return Err("scale length must equal tensor width".into()); }
        if self.normalization == Normalization::LayerNorm && self.bias.len() != cols { return Err("layer norm bias length must equal tensor width".into()); }
        if self.scale.iter().chain(self.bias.iter()).any(|v| !v.is_finite()) { return Err("weights must be finite".into()); }
        Ok(())
    }
}

fn activate(x: f32, activation: Activation) -> f32 {
    match activation {
        Activation::None => x,
        Activation::Gelu => 0.5 * x * (1.0 + (0.797_884_6 * (x + 0.044_715 * x * x * x)).tanh()),
        Activation::Silu => x / (1.0 + (-x).exp()),
        Activation::Tanh => x.tanh(),
    }
}
fn norm_row(row: &[f32], pipeline: &Pipeline) -> Vec<f32> {
    let n = row.len() as f32;
    let mean = if pipeline.normalization == Normalization::LayerNorm { row.iter().sum::<f32>() / n } else { 0.0 };
    let variance = if pipeline.normalization == Normalization::LayerNorm {
        row.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / n
    } else { row.iter().map(|x| x * x).sum::<f32>() / n };
    let inv = 1.0 / (variance + pipeline.epsilon).sqrt();
    row.iter().enumerate().map(|(i, x)| {
        let v = (x - mean) * inv;
        if pipeline.normalization == Normalization::None { *x } else {
            v * pipeline.scale[i] + if pipeline.normalization == Normalization::LayerNorm { pipeline.bias[i] } else { 0.0 }
        }
    }).collect()
}

/// Reference implementation deliberately materializes normalization before activation.
pub fn reference(input: &Tensor, p: &Pipeline) -> Result<Tensor, String> {
    p.validate(input.cols)?;
    let mut out = Vec::with_capacity(input.data.len());
    for row in input.data.chunks(input.cols.max(1)).take(input.rows) {
        let normalized = norm_row(row, p);
        out.extend(normalized.into_iter().map(|x| activate(x, p.activation)));
    }
    Tensor::new(input.rows, input.cols, out)
}

#[derive(Clone, Debug, Serialize)]
pub struct Dispatch { pub kernel: String, pub fallback_reason: Option<String> }
pub fn dispatch(layout: Layout, normalization: Normalization, activation: Activation) -> Dispatch {
    if layout == Layout::Contiguous {
        Dispatch { kernel: "fused_row_f32".into(), fallback_reason: None }
    } else {
        Dispatch { kernel: "reference_fallback".into(), fallback_reason: Some("strided layouts are not supported by the fused CPU kernel".into()) }
    }
}

pub fn fused(input: &Tensor, p: &Pipeline, layout: Layout) -> Result<(Tensor, Dispatch), String> {
    p.validate(input.cols)?;
    let choice = dispatch(layout, p.normalization, p.activation);
    if layout == Layout::Strided { return Ok((reference(input, p)?, choice)); }
    let mut out = Vec::with_capacity(input.data.len());
    for row in input.data.chunks(input.cols.max(1)).take(input.rows) {
        if p.normalization == Normalization::None { out.extend(row.iter().map(|x| activate(*x, p.activation))); }
        else {
            let n = row.len() as f32;
            let mean = if p.normalization == Normalization::LayerNorm { row.iter().sum::<f32>() / n } else { 0.0 };
            let variance = if p.normalization == Normalization::LayerNorm { row.iter().map(|x| (x-mean).powi(2)).sum::<f32>() / n } else { row.iter().map(|x| x*x).sum::<f32>() / n };
            let inv = 1.0 / (variance + p.epsilon).sqrt();
            for (i, x) in row.iter().enumerate() { let mut v = (x-mean)*inv*p.scale[i]; if p.normalization == Normalization::LayerNorm { v += p.bias[i]; } out.push(activate(v,p.activation)); }
        }
    }
    Ok((Tensor::new(input.rows,input.cols,out)?, choice))
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct ErrorStats { pub max_absolute: f32, pub mean_absolute: f64, pub max_relative: f32, pub mean_relative: f64 }
pub fn compare(reference: &Tensor, candidate: &Tensor) -> Result<ErrorStats, String> {
    if reference.rows != candidate.rows || reference.cols != candidate.cols { return Err("output shapes differ".into()); }
    let mut ma: f32 = 0.0; let mut mr: f32 = 0.0; let mut sa = 0.0f64; let mut sr = 0.0f64;
    for (a,b) in reference.data.iter().zip(&candidate.data) {
        let e = (a-b).abs(); let r = e / a.abs().max(1e-12); ma=ma.max(e); mr=mr.max(r); sa+=e as f64; sr+=r as f64;
    }
    let n=reference.data.len().max(1) as f64;
    Ok(ErrorStats { max_absolute:ma, mean_absolute:sa/n, max_relative:mr, mean_relative:sr/n })
}

impl fmt::Display for Layout { fn fmt(&self, f:&mut fmt::Formatter<'_>)->fmt::Result { write!(f,"{}",match self { Layout::Contiguous=>"contiguous",Layout::Strided=>"strided" }) } }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fused_matches_materialized_pipeline_and_falls_back_for_strides() {
        let x=Tensor::new(2,3,vec![1.,-2.,3.,4.,0.,-1.]).unwrap();
        let p=Pipeline{normalization:Normalization::LayerNorm,activation:Activation::Silu,epsilon:1e-5,scale:vec![1.,0.5,2.],bias:vec![0.,1.,-1.]};
        let a=reference(&x,&p).unwrap(); let (b,d)=fused(&x,&p,Layout::Contiguous).unwrap();
        assert!(compare(&a,&b).unwrap().max_absolute < 1e-6);
        let (_,fallback)=fused(&x,&p,Layout::Strided).unwrap(); assert_eq!(fallback.kernel,"reference_fallback");
        assert!(d.fallback_reason.is_none());
    }
}
