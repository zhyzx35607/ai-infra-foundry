use quantization_calibrator::{
    Calibrator, Config, Granularity, NonFinitePolicy, RangeMethod, Scheme,
};
use serde::{Deserialize, Serialize};
use std::{env, fs, process};

const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_VALUES: usize = 2_000_000;
const MAX_LAYERS: usize = 4096;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Trace {
    schema_version: u32,
    layers: Vec<Layer>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Layer {
    name: String,
    channels: usize,
    weight_shape: Vec<usize>,
    weights: Vec<f32>,
    observations: Vec<f32>,
}

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    trace_schema_version: u32,
    recommendations: Vec<Recommendation>,
}

#[derive(Serialize)]
struct Recommendation {
    layer: String,
    tensor: &'static str,
    method: &'static str,
    granularity: &'static str,
    scheme: &'static str,
    bits: u8,
    estimated_mae: f64,
    max_absolute_error: f64,
    saturation_fraction: f64,
    storage_reduction_fraction: f64,
    latency_proxy_bits: u8,
    budget_violation: bool,
    rationale: &'static str,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("quantization-calibrator [--input trace.json | --generate N] [--seed N] [--error-budget F] [--bits 4,8,16]");
        return Ok(());
    }
    let seed = arg(&args, "--seed").map_or(Ok(7u64), |s| s.parse())?;
    let budget = arg(&args, "--error-budget").map_or(Ok(f64::INFINITY), |s| s.parse())?;
    if !budget.is_finite() && budget != f64::INFINITY || budget < 0.0 {
        return Err("error budget must be nonnegative".into());
    }
    let bits: Vec<u8> = arg(&args, "--bits")
        .unwrap_or_else(|| "4,8,16".into())
        .split(',')
        .map(str::parse)
        .collect::<Result<_, _>>()?;
    if bits.is_empty() || bits.iter().any(|b| !(2..=16).contains(b)) {
        return Err("bits must be comma-separated integers from 2 to 16".into());
    }
    let trace = if let Some(path) = arg(&args, "--input") {
        let bytes = fs::read(path)?;
        if bytes.len() > MAX_INPUT_BYTES {
            return Err("input exceeds 8 MiB limit".into());
        }
        serde_json::from_slice::<Trace>(&bytes)?
    } else {
        let count = arg(&args, "--generate").map_or(Ok(100_000usize), |s| s.parse())?;
        let channels = arg(&args, "--channels").map_or(Ok(8usize), |s| s.parse())?;
        if count > MAX_VALUES || channels == 0 || channels > 4096 {
            return Err("generated trace dimensions exceed limits".into());
        }
        synthetic_trace(count, channels, seed)
    };
    validate(&trace)?;
    let mut recommendations = Vec::new();
    for layer in &trace.layers {
        for (tensor, values) in [
            ("weights", &layer.weights),
            ("activations", &layer.observations),
        ] {
            let mut calibrator = Calibrator::new(Config {
                channels: layer.channels,
                sample_capacity: 4096,
                histogram_bins: 512,
                percentile: 99.9,
                seed,
                non_finite: NonFinitePolicy::Reject,
            })?;
            calibrator.update(values)?;
            for method in [
                RangeMethod::MinMax,
                RangeMethod::Percentile,
                RangeMethod::Histogram,
            ] {
                for granularity in [Granularity::Tensor, Granularity::Channel] {
                    for scheme in [Scheme::Symmetric, Scheme::Asymmetric] {
                        for &bit in &bits {
                            let plan =
                                calibrator.plan_scheme(method, bit, true, granularity, scheme)?;
                            let denom = plan.mean_absolute_error.len().max(1) as f64;
                            let error = plan.mean_absolute_error.iter().sum::<f64>() / denom;
                            recommendations.push(Recommendation {
                                layer: layer.name.clone(), tensor,
                                method: method_name(method),
                                granularity: if granularity == Granularity::Tensor { "per_tensor" } else { "per_channel" },
                                scheme: if scheme == Scheme::Symmetric { "symmetric" } else { "asymmetric" },
                                bits: bit, estimated_mae: error,
                                max_absolute_error: plan.max_absolute_error.iter().copied().fold(0.0, f64::max),
                                saturation_fraction: plan.saturation_fraction.iter().sum::<f64>() / denom,
                                storage_reduction_fraction: 1.0 - bit as f64 / 32.0,
                                latency_proxy_bits: bit,
                                budget_violation: error > budget,
                                rationale: if error <= budget { "within error budget; lower bit width reduces storage" } else { "exceeds error budget; increase bit width or revise clipping and granularity" },
                            });
                        }
                    }
                }
            }
        }
    }
    println!(
        "{}",
        serde_json::to_string(&Report {
            schema_version: 1,
            trace_schema_version: trace.schema_version,
            recommendations
        })?
    );
    Ok(())
}

fn validate(trace: &Trace) -> Result<(), Box<dyn std::error::Error>> {
    if trace.schema_version != 1 {
        return Err("unsupported trace schema_version (expected 1)".into());
    }
    if trace.layers.is_empty() || trace.layers.len() > MAX_LAYERS {
        return Err("layers must be in 1..=4096".into());
    }
    let mut total = 0usize;
    for layer in &trace.layers {
        if layer.name.is_empty() || layer.name.len() > 256 {
            return Err("layer name must contain 1..=256 bytes".into());
        }
        if layer.channels == 0 || layer.channels > 4096 {
            return Err("channels must be in 1..=4096".into());
        }
        if layer.weight_shape.is_empty() || layer.weight_shape.contains(&0) {
            return Err("weight_shape dimensions must be positive".into());
        }
        let elements = layer
            .weight_shape
            .iter()
            .try_fold(1usize, |a, b| a.checked_mul(*b))
            .ok_or("weight_shape overflow")?;
        if elements != layer.weights.len() {
            return Err("weight_shape does not match weights length".into());
        }
        if layer.weights.is_empty() || layer.observations.is_empty() {
            return Err("weights and observations must not be empty".into());
        }
        total = total
            .checked_add(layer.weights.len())
            .and_then(|n| n.checked_add(layer.observations.len()))
            .ok_or("trace size overflow")?;
        if total > MAX_VALUES {
            return Err("trace exceeds 2,000,000 values".into());
        }
        if layer
            .weights
            .iter()
            .chain(&layer.observations)
            .any(|x| !x.is_finite())
        {
            return Err("trace values must be finite".into());
        }
    }
    Ok(())
}

fn method_name(method: RangeMethod) -> &'static str {
    match method {
        RangeMethod::MinMax => "minmax",
        RangeMethod::Percentile => "percentile",
        RangeMethod::Histogram => "histogram",
    }
}

fn synthetic_trace(count: usize, channels: usize, seed: u64) -> Trace {
    let values = generate(count, seed);
    Trace {
        schema_version: 1,
        layers: vec![Layer {
            name: "synthetic.layer".into(),
            channels,
            weight_shape: vec![count.max(1)],
            weights: if count == 0 {
                vec![0.0]
            } else {
                values.clone()
            },
            observations: if count == 0 { vec![0.0] } else { values },
        }],
    }
}

fn generate(count: usize, seed: u64) -> Vec<f32> {
    let mut state = seed.max(1);
    (0..count)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let value = ((state >> 40) as i32 as f32) / i32::MAX as f32;
            if i % 997 == 0 {
                value * 20.0
            } else {
                value
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_validation_and_generator_are_deterministic() {
        let trace: Trace = serde_json::from_str(r#"{"schema_version":1,"layers":[{"name":"dense","channels":2,"weight_shape":[2],"weights":[1,-1],"observations":[0.5,0.1]}]}"#).unwrap();
        validate(&trace).unwrap();
        assert_eq!(generate(128, 9), generate(128, 9));
        let mut bad = trace;
        bad.layers[0].weight_shape = vec![3];
        assert!(validate(&bad).is_err());
        assert!(
            serde_json::from_str::<Trace>(r#"{"schema_version":1,"layers":[],"extra":1}"#).is_err()
        );
    }
}
