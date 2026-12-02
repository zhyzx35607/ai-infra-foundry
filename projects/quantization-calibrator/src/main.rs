use quantization_calibrator::{
    Calibrator, Config, Granularity, NonFinitePolicy, RangeMethod, Scheme,
};
use std::{
    env,
    fs::File,
    io::{BufRead, BufReader, Read},
    process,
};

const MAX_VALUES: usize = 2_000_000;
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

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
    if budget.is_nan() || budget < 0.0 {
        return Err("error budget must be nonnegative".into());
    }
    let bit_list = arg(&args, "--bits").unwrap_or_else(|| "4,8,16".into());
    let bits: Vec<u8> = bit_list
        .split(',')
        .map(str::parse)
        .collect::<Result<_, _>>()?;
    if bits.is_empty() || bits.iter().any(|b| !(2..=16).contains(b)) {
        return Err("bits must be comma-separated integers from 2 to 16".into());
    }
    let input = arg(&args, "--input");
    let generated = if input.is_none() {
        let count = arg(&args, "--generate").map_or(Ok(100_000usize), |s| s.parse())?;
        let channels = arg(&args, "--channels").map_or(Ok(8usize), |s| s.parse())?;
        if count > MAX_VALUES || channels == 0 || channels > 4096 {
            return Err("generated trace dimensions exceed limits".into());
        }
        Some((channels, generate(count, seed)))
    } else {
        None
    };
    let channels = if let Some((channels, _)) = &generated {
        *channels
    } else {
        inspect_input(input.as_deref().unwrap())?.0
    };
    let mut calibrator = Calibrator::new(Config {
        channels,
        sample_capacity: 4096,
        histogram_bins: 512,
        percentile: 99.9,
        seed,
        non_finite: NonFinitePolicy::Reject,
    })?;
    let observations = if let Some((_, values)) = &generated {
        calibrator.update(values)?;
        values.len()
    } else {
        let mut count = 0;
        for_each_input(input.as_deref().unwrap(), channels, &mut |values| {
            count += values.len();
            if count > MAX_VALUES {
                return Err("trace exceeds 2,000,000 values".into());
            }
            calibrator.update(values)?;
            Ok(())
        })?;
        count
    };
    let tensor_bytes = observations.saturating_mul(4);
    let mut plans = Vec::new();
    for method in [
        RangeMethod::MinMax,
        RangeMethod::Percentile,
        RangeMethod::Histogram,
    ] {
        for granularity in [Granularity::Tensor, Granularity::Channel] {
            for scheme in [Scheme::Symmetric, Scheme::Asymmetric] {
                for &bit in &bits {
                    let mut plan =
                        calibrator.plan_scheme(method, bit, true, granularity, scheme)?;
                    if let Some((_, values)) = &generated {
                        calibrator.begin_measurement();
                        calibrator.measure(values, &mut plan)?;
                        calibrator.finish_measurement(&mut plan)?;
                    } else {
                        calibrator.begin_measurement();
                        for_each_input(input.as_deref().unwrap(), channels, &mut |values| {
                            calibrator.measure(values, &mut plan)?;
                            Ok(())
                        })?;
                        calibrator.finish_measurement(&mut plan)?;
                    }
                    let error = plan.mean_absolute_error.iter().sum::<f64>()
                        / plan.mean_absolute_error.len().max(1) as f64;
                    let reduction = 1.0 - bit as f64 / 32.0;
                    let violation = error > budget;
                    plans.push(format!("{{\"method\":\"{}\",\"granularity\":\"{}\",\"scheme\":\"{}\",\"bits\":{},\"estimated_mae\":{:.12},\"estimated_mse\":{:.12},\"max_absolute_error\":{:.12},\"saturation_fraction\":{:.12},\"storage_reduction_fraction\":{:.6},\"latency_proxy_bits\":{},\"budget_violation\":{},\"rationale\":\"{}\"}}", method_name(method), if granularity == Granularity::Tensor {"per_tensor"} else {"per_channel"}, if scheme == Scheme::Symmetric {"symmetric"} else {"asymmetric"}, bit, error, plan.mean_squared_error.iter().sum::<f64>() / plan.mean_squared_error.len().max(1) as f64, plan.max_absolute_error.iter().copied().fold(0.0, f64::max), plan.saturation_fraction.iter().sum::<f64>() / plan.saturation_fraction.len().max(1) as f64, reduction, bit, violation, rationale(error, budget, bit)));
                }
            }
        }
    }
    println!("{{\"schema_version\":2,\"trace_schema_version\":1,\"channels\":{},\"observations\":{},\"input_bytes\":{},\"recommendations\":[{}]}}", channels, observations, tensor_bytes, plans.join(","));
    Ok(())
}

fn method_name(method: RangeMethod) -> &'static str {
    match method {
        RangeMethod::MinMax => "minmax",
        RangeMethod::Percentile => "percentile",
        RangeMethod::Histogram => "histogram",
    }
}
fn rationale(error: f64, budget: f64, bits: u8) -> &'static str {
    if error <= budget {
        "within error budget; prefer lower bit width for storage"
    } else if bits < 8 {
        "exceeds error budget; increase bit width or revise clipping"
    } else {
        "exceeds error budget; inspect outliers or use per-channel calibration"
    }
}

fn generate(count: usize, seed: u64) -> Vec<f32> {
    let mut state = seed.max(1);
    (0..count)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let base = ((state >> 40) as i32 as f32) / i32::MAX as f32;
            if i % 997 == 0 {
                base * 20.0
            } else {
                base
            }
        })
        .collect()
}

// Each JSONL record is a version 1 trace object containing a `channels` count and
// a flat interleaved `observations` array.
fn parse_trace(input: &str) -> Result<(usize, Vec<f32>), Box<dyn std::error::Error>> {
    if !input.trim_start().starts_with('{') || !input.trim_end().ends_with('}') {
        return Err("trace must be a JSON object".into());
    }
    let version = json_number(input, "schema_version")? as usize;
    if version != 1 {
        return Err("unsupported trace schema_version (expected 1)".into());
    }
    let channels = json_number(input, "channels")? as usize;
    if channels == 0 || channels > 4096 {
        return Err("channels must be in 1..=4096".into());
    }
    let key = input
        .find("\"observations\"")
        .ok_or("missing observations array")?;
    let start = input[key..]
        .find('[')
        .ok_or("observations must be an array")?
        + key
        + 1;
    let end = input[start..]
        .find(']')
        .ok_or("unterminated observations array")?
        + start;
    let slice = &input[start..end];
    let mut values = Vec::new();
    for token in slice.split(',').filter(|token| !token.trim().is_empty()) {
        if values.len() >= MAX_VALUES {
            return Err("trace exceeds 2,000,000 values".into());
        }
        let value: f32 = token.trim().parse()?;
        if !value.is_finite() {
            return Err("observations must be finite".into());
        }
        values.push(value);
    }
    if values.is_empty() {
        return Err("observations must not be empty".into());
    }
    Ok((channels, values))
}

fn for_each_input(
    path: &str,
    channels: usize,
    callback: &mut impl FnMut(&[f32]) -> Result<(), Box<dyn std::error::Error>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut limited = reader.by_ref().take((MAX_LINE_BYTES + 1) as u64);
        let read = limited.read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        if line.len() > MAX_LINE_BYTES {
            return Err("JSONL record exceeds 8 MiB limit".into());
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let text = std::str::from_utf8(&line)?;
        let (record_channels, values) = parse_trace(text)?;
        if record_channels != channels {
            return Err("channel count changed between JSONL records".into());
        }
        callback(&values)?;
    }
    Ok(())
}

fn inspect_input(path: &str) -> Result<(usize, usize), Box<dyn std::error::Error>> {
    let mut channels = None;
    let mut count = 0usize;
    let mut reader = BufReader::new(File::open(path)?);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader
            .by_ref()
            .take((MAX_LINE_BYTES + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        if line.len() > MAX_LINE_BYTES {
            return Err("JSONL record exceeds 8 MiB limit".into());
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let (record_channels, values) = parse_trace(std::str::from_utf8(&line)?)?;
        if channels.is_some_and(|n| n != record_channels) {
            return Err("channel count changed between JSONL records".into());
        }
        channels = Some(record_channels);
        count += values.len();
        if count > MAX_VALUES {
            return Err("trace exceeds 2,000,000 values".into());
        }
    }
    Ok((channels.ok_or("input contains no JSONL records")?, count))
}

fn json_number(input: &str, key: &str) -> Result<u64, Box<dyn std::error::Error>> {
    let marker = format!("\"{key}\"");
    let pos = input
        .find(&marker)
        .ok_or_else(|| format!("missing {key}"))?
        + marker.len();
    let tail = input[pos..]
        .trim_start()
        .strip_prefix(':')
        .ok_or_else(|| format!("invalid {key}"))?
        .trim_start();
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return Err(format!("invalid {key}").into());
    }
    Ok(digits.parse()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schema_limits_and_determinism() {
        let (channels, values) =
            parse_trace(r#"{"schema_version":1,"channels":2,"observations":[1,-1,0.5]}"#).unwrap();
        assert_eq!(channels, 2);
        assert_eq!(generate(128, 9), generate(128, 9));
        assert!(parse_trace(r#"{"schema_version":2,"channels":1,"observations":[1]}"#).is_err());
        assert_eq!(values.len(), 3);
    }
}
