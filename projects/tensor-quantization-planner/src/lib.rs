use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_ELEMENTS: usize = 1_000_000;
pub const MAX_CHANNELS: usize = 65_536;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Encoding {
    F32,
    F64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Calibration {
    pub encoding: Encoding,
    pub shape: Vec<usize>,
    #[serde(default)]
    pub channel_axis: Option<usize>,
    pub values: Vec<f64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Granularity {
    PerTensor,
    PerChannel,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Scheme {
    Symmetric,
    Asymmetric,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub calibration: Calibration,
    pub granularity: Granularity,
    pub schemes: Vec<Scheme>,
    pub bit_widths: Vec<u8>,
    #[serde(default)]
    pub max_storage_bytes: Option<u64>,
    #[serde(default)]
    pub max_mean_squared_error: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct QuantParams {
    pub channel: Option<usize>,
    pub scale: f64,
    pub zero_point: i64,
    pub qmin: i64,
    pub qmax: i64,
    pub min: f64,
    pub max: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ErrorMetrics {
    pub absolute_error_sum: f64,
    pub mean_absolute_error: f64,
    pub squared_error_sum: f64,
    pub mean_squared_error: f64,
    pub max_absolute_error: f64,
    pub elements: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChannelError {
    pub channel: usize,
    pub metrics: ErrorMetrics,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Candidate {
    pub bit_width: u8,
    pub scheme: Scheme,
    pub granularity: Granularity,
    pub storage_bytes: u64,
    pub parameters: Vec<QuantParams>,
    pub error: ErrorMetrics,
    pub channel_errors: Vec<ChannelError>,
    pub meets_thresholds: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Plan {
    pub schema_version: u32,
    pub encoding: Encoding,
    pub shape: Vec<usize>,
    pub candidates: Vec<Candidate>,
}

fn validate(req: &Request) -> Result<(usize, usize, usize), String> {
    let c = &req.calibration;
    if c.shape.is_empty() || c.shape.contains(&0) {
        return Err("shape dimensions must be positive".into());
    }
    let count = c
        .shape
        .iter()
        .try_fold(1usize, |n, d| n.checked_mul(*d))
        .ok_or("shape element count overflow")?;
    if count > MAX_ELEMENTS {
        return Err(format!("sample exceeds {MAX_ELEMENTS} element limit"));
    }
    if c.values.len() != count {
        return Err(format!(
            "shape requires {count} values, got {}",
            c.values.len()
        ));
    }
    let (size, axis) = match c.encoding {
        Encoding::F32 => (4, 0),
        Encoding::F64 => (8, 0),
    };
    for (i, v) in c.values.iter().enumerate() {
        if !v.is_finite() {
            return Err(format!("sample value {i} is not finite"));
        }
        if c.encoding == Encoding::F32 && !(*v as f32).is_finite() {
            return Err(format!("sample value {i} is outside f32 range"));
        }
    }
    let channels = match req.granularity {
        Granularity::PerTensor => 1,
        Granularity::PerChannel => {
            let a = c
                .channel_axis
                .ok_or("per-channel granularity requires channel_axis")?;
            if a >= c.shape.len() {
                return Err("channel_axis is outside tensor rank".into());
            }
            let n = c.shape[a];
            if n > MAX_CHANNELS {
                return Err(format!("channel count exceeds {MAX_CHANNELS} limit"));
            }
            n
        }
    };
    if req.bit_widths.is_empty() || req.schemes.is_empty() {
        return Err("bit_widths and schemes must be non-empty".into());
    }
    if req.bit_widths.iter().any(|b| *b < 2 || *b > 16) {
        return Err("bit widths must be in 2..=16".into());
    }
    if req
        .max_mean_squared_error
        .is_some_and(|v| !v.is_finite() || v < 0.0)
    {
        return Err("max_mean_squared_error must be finite and non-negative".into());
    }
    if req.schemes.iter().collect::<BTreeSet<_>>().len() != req.schemes.len()
        || req.bit_widths.iter().collect::<BTreeSet<_>>().len() != req.bit_widths.len()
    {
        return Err("schemes and bit_widths must not contain duplicates".into());
    }
    let _ = (size, axis);
    Ok((count, channels, c.shape.len()))
}

fn channel_for(flat: usize, shape: &[usize], axis: usize) -> usize {
    let stride: usize = shape[axis + 1..].iter().product();
    (flat / stride) % shape[axis]
}

fn metrics(errors: &[f64]) -> ErrorMetrics {
    let absolute_error_sum: f64 = errors.iter().map(|e| e.abs()).sum();
    let squared_error_sum: f64 = errors.iter().map(|e| e * e).sum();
    ErrorMetrics {
        absolute_error_sum,
        mean_absolute_error: absolute_error_sum / errors.len() as f64,
        squared_error_sum,
        mean_squared_error: squared_error_sum / errors.len() as f64,
        max_absolute_error: errors.iter().map(|e| e.abs()).fold(0.0, f64::max),
        elements: errors.len(),
    }
}

fn bounds(values: &[f64], bits: u8, scheme: Scheme, channel: Option<usize>) -> QuantParams {
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    match scheme {
        Scheme::Symmetric => {
            let qmax = (1i64 << (bits - 1)) - 1;
            let qmin = -qmax;
            let range = min.abs().max(max.abs());
            let scale = if range == 0.0 {
                1.0
            } else {
                range / qmax as f64
            };
            QuantParams {
                channel,
                scale,
                zero_point: 0,
                qmin,
                qmax,
                min,
                max,
            }
        }
        Scheme::Asymmetric => {
            let qmin = 0i64;
            let qmax = (1i64 << bits) - 1;
            let range = max - min;
            let scale = if range == 0.0 {
                1.0
            } else {
                range / qmax as f64
            };
            let zero = (qmin as f64 - min / scale)
                .round()
                .clamp(qmin as f64, qmax as f64) as i64;
            QuantParams {
                channel,
                scale,
                zero_point: zero,
                qmin,
                qmax,
                min,
                max,
            }
        }
    }
}

fn quantize(v: f64, p: &QuantParams) -> f64 {
    ((v / p.scale).round() as i64 + p.zero_point)
        .clamp(p.qmin, p.qmax)
        .saturating_sub(p.zero_point) as f64
        * p.scale
}

pub fn plan(req: &Request) -> Result<Plan, String> {
    let (count, channels, _) = validate(req)?;
    let c = &req.calibration;
    let channel_axis = c.channel_axis.unwrap_or(0);
    let groups = if req.granularity == Granularity::PerTensor {
        vec![c.values.clone()]
    } else {
        (0..channels)
            .map(|ch| {
                c.values
                    .iter()
                    .enumerate()
                    .filter_map(|(i, v)| {
                        (channel_for(i, &c.shape, channel_axis) == ch).then_some(*v)
                    })
                    .collect()
            })
            .collect()
    };
    let mut candidates = Vec::new();
    for &bits in &req.bit_widths {
        for &scheme in &req.schemes {
            let parameters: Vec<_> = groups
                .iter()
                .enumerate()
                .map(|(i, g)| {
                    bounds(
                        g,
                        bits,
                        scheme,
                        (req.granularity == Granularity::PerChannel).then_some(i),
                    )
                })
                .collect();
            let mut all_errors = Vec::with_capacity(count);
            let mut by_channel = vec![Vec::new(); channels];
            for (i, &v) in c.values.iter().enumerate() {
                let ch = if req.granularity == Granularity::PerChannel {
                    channel_for(i, &c.shape, channel_axis)
                } else {
                    0
                };
                let reconstructed = quantize(
                    v,
                    &parameters[if req.granularity == Granularity::PerChannel {
                        ch
                    } else {
                        0
                    }],
                );
                let reconstructed = if c.encoding == Encoding::F32 {
                    reconstructed as f32 as f64
                } else {
                    reconstructed
                };
                let error = reconstructed - v;
                all_errors.push(error);
                by_channel[ch].push(error);
            }
            let error = metrics(&all_errors);
            let channel_errors = (0..channels)
                .map(|ch| ChannelError {
                    channel: ch,
                    metrics: metrics(&by_channel[ch]),
                })
                .collect();
            let storage_bytes = (count as u64)
                .checked_mul(u64::from(bits))
                .and_then(|b| b.checked_add(7))
                .ok_or("storage size overflow")?
                / 8;
            let meets_thresholds = req
                .max_storage_bytes
                .is_none_or(|limit| storage_bytes <= limit)
                && req
                    .max_mean_squared_error
                    .is_none_or(|limit| error.mean_squared_error <= limit);
            candidates.push(Candidate {
                bit_width: bits,
                scheme,
                granularity: req.granularity,
                storage_bytes,
                parameters,
                error,
                channel_errors,
                meets_thresholds,
            });
        }
    }
    candidates.sort_by(|a, b| {
        a.bit_width
            .cmp(&b.bit_width)
            .then_with(|| (a.scheme as u8).cmp(&(b.scheme as u8)))
    });
    Ok(Plan {
        schema_version: 1,
        encoding: c.encoding,
        shape: c.shape.clone(),
        candidates,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(values: Vec<f64>, shape: Vec<usize>, granularity: Granularity) -> Request {
        Request {
            calibration: Calibration {
                encoding: Encoding::F32,
                shape,
                channel_axis: Some(0),
                values,
            },
            granularity,
            schemes: vec![Scheme::Symmetric, Scheme::Asymmetric],
            bit_widths: vec![4, 8],
            max_storage_bytes: None,
            max_mean_squared_error: None,
        }
    }

    #[test]
    fn constant_and_outlier_reports_are_finite_and_repeatable() {
        for values in [vec![3.0; 4], vec![-1.0, 0.0, 0.5, 40.0]] {
            let req = request(values, vec![4], Granularity::PerTensor);
            let first = plan(&req).unwrap();
            assert_eq!(first, plan(&req).unwrap());
            assert!(first.candidates.iter().all(|c| c
                .parameters
                .iter()
                .all(|p| p.scale.is_finite() && p.scale > 0.0)
                && c.error.mean_squared_error.is_finite()));
        }
    }

    #[test]
    fn per_channel_attributes_error_and_storage_increases_with_width() {
        let req = request(
            vec![0.1, 0.2, -10.0, 10.0, 0.3, -20.0],
            vec![3, 2],
            Granularity::PerChannel,
        );
        let p = plan(&req).unwrap();
        let low = &p.candidates[0];
        let high = p.candidates.iter().find(|c| c.bit_width == 8).unwrap();
        assert_eq!(low.channel_errors.len(), 3);
        assert_eq!(low.parameters[1].channel, Some(1));
        assert!(high.storage_bytes >= low.storage_bytes);
        assert_eq!(low.error.elements, 6);
    }
}
