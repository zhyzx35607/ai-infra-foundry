use quantization_calibrator::{Calibrator, Config, Granularity, NonFinitePolicy, RangeMethod};
use std::{env, process, time::Instant};

fn arg<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> T {
    args.windows(2)
        .find(|w| w[0] == name)
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(default)
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = env::args().collect();
    let n = arg(&a, "--values", 100_000usize);
    let channels = arg(&a, "--channels", 8usize);
    let capacity = arg(&a, "--capacity", 4096usize);
    let seed = arg(&a, "--seed", 7u64);
    let bits = arg(&a, "--bits", 8u8);
    let bins = arg(&a, "--bins", 512usize);
    let percentile = arg(&a, "--percentile", 99.9f64);
    let method = match a
        .iter()
        .position(|x| x == "--method")
        .and_then(|i| a.get(i + 1))
        .map(String::as_str)
        .unwrap_or("histogram")
    {
        "minmax" => RangeMethod::MinMax,
        "percentile" => RangeMethod::Percentile,
        "histogram" => RangeMethod::Histogram,
        _ => return Err("method must be minmax, percentile, or histogram".into()),
    };
    let gran = if a.iter().any(|x| x == "--per-tensor") {
        Granularity::Tensor
    } else {
        Granularity::Channel
    };
    let mut c = Calibrator::new(Config {
        channels,
        sample_capacity: capacity,
        histogram_bins: bins,
        percentile,
        seed,
        non_finite: NonFinitePolicy::Ignore,
    })?;
    let mut state = seed.max(1);
    let mut batch = Vec::with_capacity(2048);
    let started = Instant::now();
    for i in 0..n {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let noise = ((state >> 40) as i32 as f32) / (i32::MAX as f32);
        let outlier = if i % 997 == 0 { noise * 20.0 } else { noise };
        batch.push(outlier);
        if batch.len() == 2048 {
            c.update(&batch)?;
            batch.clear();
        }
    }
    if !batch.is_empty() {
        c.update(&batch)?;
    }
    let _elapsed = started.elapsed();
    let p = c.plan(method, bits, true, gran)?;
    println!("{{\"method\":\"{method:?}\",\"granularity\":\"{gran:?}\",\"values\":{n},\"retained_samples\":{},\"sample_memory_bytes\":{},\"sample_memory_limit_bytes\":{},\"plan\":{{\"bits\":{},\"scales\":{:?},\"zero_points\":{:?},\"low\":{:?},\"high\":{:?},\"saturation_fraction\":{:?},\"mean_absolute_error\":{:?},\"max_absolute_error\":{:?},\"finite_values\":{:?},\"ignored_non_finite\":{}}}}}",c.retained_sample_values(),c.sample_memory_bytes(),channels*capacity*8,p.bits,p.scales,p.zero_points,p.low,p.high,p.saturation_fraction,p.mean_absolute_error,p.max_absolute_error,p.finite_values,p.ignored_non_finite);
    if a.iter().any(|x| x == "--bench") {
        eprintln!(
            "benchmark: values={n} elapsed_seconds={:.6} throughput_values_per_second={:.3}",
            _elapsed.as_secs_f64(),
            n as f64 / _elapsed.as_secs_f64().max(f64::MIN_POSITIVE)
        );
    }
    Ok(())
}
