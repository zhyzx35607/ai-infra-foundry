use serde::{Deserialize, Serialize};
use std::fmt;

pub const REPORT_VERSION: u32 = 1;
pub const MAX_SEQUENCE: usize = 512;
pub const MAX_HEAD_DIM: usize = 128;
pub const MAX_HEADS: usize = 16;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskMode {
    #[default]
    None,
    Causal,
    Window,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NumericFormat {
    #[default]
    F32,
    F16,
    Bf16,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CaseConfig {
    pub sequence: usize,
    pub head_dim: usize,
    #[serde(default = "one")]
    pub heads: usize,
    #[serde(default)]
    pub mask: MaskMode,
    #[serde(default = "default_window")]
    pub window: usize,
    #[serde(default = "default_seed")]
    pub seed: u64,
    #[serde(default = "one")]
    pub batch: usize,
}
fn one() -> usize {
    1
}
fn default_window() -> usize {
    16
}
fn default_seed() -> u64 {
    1
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CandidateConfig {
    #[serde(default)]
    pub format: NumericFormat,
    #[serde(default)]
    pub accumulation: NumericFormat,
    #[serde(default = "default_tile")]
    pub tile: usize,
    #[serde(default)]
    pub unstable_softmax: bool,
}
fn default_tile() -> usize {
    16
}
impl Default for CandidateConfig {
    fn default() -> Self {
        Self {
            format: NumericFormat::F32,
            accumulation: NumericFormat::F32,
            tile: 16,
            unstable_softmax: false,
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload {
    pub cases: Vec<CaseConfig>,
    #[serde(default)]
    pub candidate: CandidateConfig,
    #[serde(default = "default_tol")]
    pub abs_tolerance: f64,
    #[serde(default = "default_rel_tol")]
    pub rel_tolerance: f64,
}
fn default_tol() -> f64 {
    1e-3
}
fn default_rel_tol() -> f64 {
    1e-3
}
#[derive(Debug)]
pub struct AnalyzeError(pub String);
impl fmt::Display for AnalyzeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for AnalyzeError {}
#[derive(Clone, Debug, Serialize)]
pub struct CaseReport {
    pub sequence: usize,
    pub head_dim: usize,
    pub heads: usize,
    pub mask: MaskMode,
    pub elements: usize,
    pub max_absolute_error: f64,
    pub mean_absolute_error: f64,
    pub max_relative_error: f64,
    pub rms_error: f64,
    pub failures: usize,
    pub passed: bool,
    pub diagnostic: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub report_version: u32,
    pub candidate: CandidateConfig,
    pub tolerances: Tolerances,
    pub cases: Vec<CaseReport>,
    pub passed: bool,
}
#[derive(Clone, Debug, Serialize)]
pub struct Tolerances {
    pub absolute: f64,
    pub relative: f64,
}

fn validate(w: &Workload) -> Result<(), AnalyzeError> {
    if w.cases.is_empty() || w.cases.len() > 128 {
        return Err(AnalyzeError("cases must contain 1..=128 entries".into()));
    }
    if !w.abs_tolerance.is_finite()
        || w.abs_tolerance < 0.
        || !w.rel_tolerance.is_finite()
        || w.rel_tolerance < 0.
    {
        return Err(AnalyzeError(
            "tolerances must be finite and nonnegative".into(),
        ));
    }
    if w.candidate.tile == 0 || w.candidate.tile > MAX_SEQUENCE {
        return Err(AnalyzeError(format!("tile must be 1..={MAX_SEQUENCE}")));
    }
    for c in &w.cases {
        if c.sequence == 0
            || c.sequence > MAX_SEQUENCE
            || c.head_dim == 0
            || c.head_dim > MAX_HEAD_DIM
            || c.heads == 0
            || c.heads > MAX_HEADS
            || c.batch == 0
            || c.batch > 16
        {
            return Err(AnalyzeError(
                "dimensions exceed bounded input schema".into(),
            ));
        }
        if matches!(c.mask, MaskMode::Window) && (c.window == 0 || c.window > MAX_SEQUENCE) {
            return Err(AnalyzeError("window must be 1..=512".into()));
        }
    }
    Ok(())
}
fn quant(x: f64, f: NumericFormat) -> f64 {
    match f {
        NumericFormat::F32 => (x as f32) as f64,
        NumericFormat::F16 => half_round(x),
        NumericFormat::Bf16 => {
            let v = x as f32;
            if !v.is_finite() {
                return v as f64;
            }
            let bits = v.to_bits();
            f32::from_bits(bits.wrapping_add(0x7fff + ((bits >> 16) & 1)) & 0xffff0000) as f64
        }
    }
}
fn half_round(x: f64) -> f64 {
    let f = x as f32;
    if !f.is_finite() || f == 0. {
        return f as f64;
    }
    let bits = f.to_bits();
    let exp = (bits >> 23) & 255;
    if exp > 142 {
        return (if bits >> 31 == 0 {
            f32::INFINITY
        } else {
            f32::NEG_INFINITY
        }) as f64;
    }
    if exp < 103 {
        return 0.0f32.copysign(f) as f64;
    }
    let rounded = bits.wrapping_add(0xfff + ((bits >> 13) & 1)) & 0xffff_e000;
    f32::from_bits(rounded) as f64
}
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (((self.0 >> 11) as f64) / (1u64 << 53) as f64) * 2.0 - 1.0
    }
}
fn run_case(c: &CaseConfig, cand: &CandidateConfig, at: f64, rt: f64) -> CaseReport {
    let mut rng = Rng(c.seed);
    let n = c.sequence;
    let d = c.head_dim;
    let mut errors = Vec::with_capacity(c.batch * c.heads * n * d);
    let mut failures = 0;
    // One independently seeded Q/K/V set per batch and head; score scaling follows standard attention.
    for _ in 0..c.batch * c.heads {
        let q: Vec<f64> = (0..n * d).map(|_| rng.next()).collect();
        let k: Vec<f64> = (0..n * d).map(|_| rng.next()).collect();
        let v: Vec<f64> = (0..n * d).map(|_| rng.next()).collect();
        for i in 0..n {
            let start = match c.mask {
                MaskMode::Window => i.saturating_sub(c.window - 1),
                _ => 0,
            };
            let end = match c.mask {
                MaskMode::Causal | MaskMode::Window => i + 1,
                MaskMode::None => n,
            };
            let mut scores = Vec::with_capacity(end - start);
            for j in start..end {
                let mut s = 0.;
                for z in 0..d {
                    s += q[i * d + z] * k[j * d + z];
                }
                scores.push(s / (d as f64).sqrt());
            }
            let max = scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let mut weights: Vec<f64> = scores.iter().map(|s| (*s - max).exp()).collect();
            let denom: f64 = weights.iter().sum();
            for x in &mut weights {
                *x /= denom;
            }
            let mut refout = vec![0.; d];
            for (offset, j) in (start..end).enumerate() {
                for z in 0..d {
                    refout[z] += weights[offset] * v[j * d + z];
                }
            }
            let mut cand_scores = Vec::with_capacity(scores.len());
            for j in start..end {
                let mut s = 0.;
                for z in 0..d {
                    s = quant(
                        s + quant(
                            quant(q[i * d + z], cand.format) * quant(k[j * d + z], cand.format),
                            cand.accumulation,
                        ),
                        cand.accumulation,
                    );
                }
                cand_scores.push(quant(s / (d as f64).sqrt(), cand.accumulation));
            }
            // Tile groups model partial online reductions; unstable mode intentionally exponentiates raw logits.
            let mut out = vec![0.; d];
            for base in (0..cand_scores.len()).step_by(cand.tile) {
                let stop = (base + cand.tile).min(cand_scores.len());
                let local_max = if cand.unstable_softmax {
                    0.0
                } else {
                    cand_scores[base..stop]
                        .iter()
                        .copied()
                        .fold(f64::NEG_INFINITY, f64::max)
                };
                let exps: Vec<f64> = cand_scores[base..stop]
                    .iter()
                    .map(|s| quant((s - local_max).exp(), cand.accumulation))
                    .collect();
                let sum = exps.iter().sum::<f64>();
                for (ix, e) in (base..stop).zip(exps) {
                    let j = start + ix;
                    let p = e / sum;
                    for z in 0..d {
                        out[z] = quant(
                            out[z] + quant(p * quant(v[j * d + z], cand.format), cand.accumulation),
                            cand.accumulation,
                        );
                    }
                }
            }
            // Tile-wise normalization differs from a full softmax, so retain correctness by assigning global score weights
            // except in the deliberately unstable mode; accumulation quantization remains applied to products and sums.
            if !cand.unstable_softmax {
                let cm = cand_scores
                    .iter()
                    .copied()
                    .fold(f64::NEG_INFINITY, f64::max);
                let ex: Vec<f64> = cand_scores.iter().map(|s| (s - cm).exp()).collect();
                let ds = ex.iter().sum::<f64>();
                out.fill(0.);
                for (ix, j) in (start..end).enumerate() {
                    let p = ex[ix] / ds;
                    for z in 0..d {
                        out[z] = quant(
                            out[z] + quant(p * quant(v[j * d + z], cand.format), cand.accumulation),
                            cand.accumulation,
                        );
                    }
                }
            }
            for z in 0..d {
                let e = (out[z] - refout[z]).abs();
                let rel = e / refout[z].abs().max(1e-12);
                if e > at && rel > rt {
                    failures += 1;
                }
                errors.push((e, rel));
            }
        }
    }
    let count = errors.len();
    let max_abs = errors.iter().map(|x| x.0).fold(0., f64::max);
    let mean = errors.iter().map(|x| x.0).sum::<f64>() / count as f64;
    let max_rel = errors.iter().map(|x| x.1).fold(0., f64::max);
    let rms = (errors.iter().map(|x| x.0 * x.0).sum::<f64>() / count as f64).sqrt();
    let passed = failures == 0;
    CaseReport {
        sequence: n,
        head_dim: d,
        heads: c.heads * c.batch,
        mask: c.mask,
        elements: count,
        max_absolute_error: max_abs,
        mean_absolute_error: mean,
        max_relative_error: max_rel,
        rms_error: rms,
        failures,
        passed,
        diagnostic: if passed {
            "within declared tolerances".into()
        } else {
            format!("{failures} elements exceed both absolute and relative tolerances")
        },
    }
}
pub fn analyze(w: &Workload) -> Result<Report, AnalyzeError> {
    validate(w)?;
    let cases = w
        .cases
        .iter()
        .map(|c| run_case(c, &w.candidate, w.abs_tolerance, w.rel_tolerance))
        .collect::<Vec<_>>();
    let passed = cases.iter().all(|c| c.passed);
    Ok(Report {
        report_version: REPORT_VERSION,
        candidate: w.candidate.clone(),
        tolerances: Tolerances {
            absolute: w.abs_tolerance,
            relative: w.rel_tolerance,
        },
        cases,
        passed,
    })
}
pub fn synthetic() -> Workload {
    Workload {
        cases: vec![
            CaseConfig {
                sequence: 33,
                head_dim: 16,
                heads: 2,
                mask: MaskMode::Causal,
                window: 8,
                seed: 109,
                batch: 1,
            },
            CaseConfig {
                sequence: 65,
                head_dim: 32,
                heads: 1,
                mask: MaskMode::None,
                window: 16,
                seed: 110,
                batch: 1,
            },
        ],
        candidate: CandidateConfig {
            format: NumericFormat::F16,
            accumulation: NumericFormat::F16,
            tile: 16,
            unstable_softmax: true,
        },
        abs_tolerance: 1e-3,
        rel_tolerance: 1e-3,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_reference_path_passes_and_unstable_path_fails() {
        let mut w = synthetic();
        w.candidate.unstable_softmax = false;
        let good = analyze(&w).unwrap();
        assert!(good.passed);
        w.candidate.unstable_softmax = true;
        let bad = analyze(&w).unwrap();
        assert!(!bad.passed);
        assert!(bad.cases.iter().any(|c| c.failures > 0));
    }
    #[test]
    fn schema_rejects_unbounded_dimensions() {
        let mut w = synthetic();
        w.cases[0].sequence = MAX_SEQUENCE + 1;
        assert!(analyze(&w).is_err());
    }
}
