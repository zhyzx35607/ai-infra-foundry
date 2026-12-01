use quant_calibration_lab::{
    Calibrator, Config, Granularity, NonFinitePolicy, RangeMethod, Scheme,
};
use std::{env, fs, process};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}

fn option(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("quant-calibration-lab [--generate N] [--distribution uniform|normal|outlier] [--seed N] [--bits N] [--capacity N] [--bins N] [--percentile P] [--input FILE]");
        return Ok(());
    }
    let seed = parse(&args, "--seed", 7u64)?;
    let bits = parse(&args, "--bits", 8u8)?;
    let capacity = parse(&args, "--capacity", 4096usize)?;
    let bins = parse(&args, "--bins", 512usize)?;
    let percentile = parse(&args, "--percentile", 99.0f64)?;
    let (values, dataset) = if let Some(path) = option(&args, "--input") {
        let text = fs::read_to_string(path)?;
        if text.len() > 64 * 1024 * 1024 {
            return Err("input exceeds 64 MiB".into());
        }
        let values = parse_values(&text)?;
        (values, "input".to_string())
    } else {
        let count = parse(&args, "--generate", 100_000usize)?;
        let distribution = option(&args, "--distribution").unwrap_or_else(|| "normal".into());
        let values = generate(count, seed, &distribution)?;
        (values, distribution)
    };
    let mut calibrator = Calibrator::new(Config {
        sample_capacity: capacity,
        histogram_bins: bins,
        percentile,
        seed,
        non_finite: NonFinitePolicy::Reject,
        ..Config::default()
    })?;
    if values.len() > 10_000_000 {
        return Err("input exceeds 10,000,000 values".into());
    }
    calibrator.update(&values)?;
    let mut results = Vec::new();
    for method in [
        RangeMethod::MinMax,
        RangeMethod::Percentile,
        RangeMethod::Histogram,
    ] {
        for scheme in [Scheme::Symmetric, Scheme::Asymmetric] {
            let plan = calibrator.plan_scheme(method, bits, true, Granularity::Tensor, scheme)?;
            results.push(format!("{{\"strategy\":\"{}\",\"scheme\":\"{}\",\"scale\":{},\"zero_point\":{},\"mse\":{},\"max_absolute_error\":{},\"saturation_rate\":{},\"metric_sample_count\":{}}}", method_name(method), scheme_name(scheme), number(plan.scales[0]), plan.zero_points[0], number(plan.mean_squared_error[0]), number(plan.max_absolute_error[0]), number(plan.saturation_fraction[0]), plan.metric_sample_values[0]));
        }
    }
    println!("{{\"schema_version\":1,\"engine_version\":\"1.0.0\",\"dataset\":\"{}\",\"seed\":{},\"observations\":{},\"retained_samples\":{},\"calibration_memory_bytes\":{},\"sample_capacity\":{},\"histogram_bins\":{},\"percentile\":{},\"results\":[{}]}}", dataset, seed, values.len(), calibrator.retained_sample_values(), calibrator.calibration_memory_bytes(), capacity, bins, number(percentile), results.join(","));
    Ok(())
}

fn parse<T: std::str::FromStr>(
    args: &[String],
    key: &str,
    default: T,
) -> Result<T, Box<dyn std::error::Error>>
where
    T::Err: std::error::Error + 'static,
{
    option(args, key).map_or(Ok(default), |value| Ok(value.parse()?))
}

fn number(value: f64) -> String {
    if value.is_finite() {
        format!("{value:.12}")
    } else {
        "null".into()
    }
}

fn method_name(method: RangeMethod) -> &'static str {
    match method {
        RangeMethod::MinMax => "minmax",
        RangeMethod::Percentile => "percentile",
        RangeMethod::Histogram => "histogram",
    }
}

fn scheme_name(scheme: Scheme) -> &'static str {
    match scheme {
        Scheme::Symmetric => "symmetric",
        Scheme::Asymmetric => "asymmetric",
    }
}

fn generate(
    count: usize,
    seed: u64,
    distribution: &str,
) -> Result<Vec<f32>, Box<dyn std::error::Error>> {
    if count > 10_000_000 {
        return Err("sample count exceeds 10,000,000".into());
    }
    let mut state = seed.max(1);
    let mut values = Vec::with_capacity(count);
    while values.len() < count {
        let a = random(&mut state);
        let u1 = ((a >> 11) as f64 + 1.0) / ((1u64 << 53) as f64 + 1.0);
        let u2 = (random(&mut state) >> 11) as f64 / (1u64 << 53) as f64;
        let normal = (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos();
        let value = match distribution {
            "normal" => normal,
            "uniform" => (u1 * 2.0 - 1.0) * 3.0_f64.sqrt(),
            "outlier" => {
                if values.len() % 997 == 0 {
                    normal * 20.0
                } else {
                    normal
                }
            }
            _ => return Err("distribution must be uniform, normal, or outlier".into()),
        };
        values.push(value as f32);
    }
    Ok(values)
}

fn random(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

fn parse_values(input: &str) -> Result<Vec<f32>, Box<dyn std::error::Error>> {
    let start = input
        .find('[')
        .ok_or("input must contain a numeric array")?
        + 1;
    let end = input[start..]
        .find(']')
        .ok_or("input array is unterminated")?
        + start;
    let values: Vec<f32> = input[start..end]
        .split(',')
        .filter(|part| !part.trim().is_empty())
        .map(|part| part.trim().parse())
        .collect::<Result<_, _>>()?;
    if values.is_empty() || values.iter().any(|value| !value.is_finite()) {
        return Err("input array must contain finite values".into());
    }
    Ok(values)
}
