mod wav_io;

use std::error::Error;
use std::path::PathBuf;

use polyphase_fir_resampler::verification::{
    benchmark_rates, run_verification, BenchmarkReport, RateVerification,
};
use polyphase_fir_resampler::Quality;

const DEFAULT_RATES: &[(u32, u32)] = &[(48_000, 16_000), (44_100, 48_000), (16_000, 48_000)];

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let Some(command) = args.next() else {
        print_usage();
        return Err("a subcommand is required".into());
    };

    match command.as_str() {
        "verify" => run_verify(args.collect()),
        "bench" => run_bench(args.collect()),
        "convert" => run_convert(args.collect()),
        "help" | "--help" | "-h" => {
            print_usage();
            Ok(())
        }
        other => Err(format!("unknown subcommand '{other}'").into()),
    }
}

fn run_verify(args: Vec<String>) -> Result<(), Box<dyn Error>> {
    let mut seed = 1_u64;
    let mut rates = DEFAULT_RATES.to_vec();
    let mut random_chunks = false;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--seed" => {
                seed = parse_value(&args, &mut index, "--seed")?;
            }
            "--rates" => {
                rates = parse_rates(next_value(&args, &mut index, "--rates")?)?;
            }
            "--random-chunks" => random_chunks = true,
            "--json" => json = true,
            option => return Err(format!("unknown verify option '{option}'").into()),
        }
        index += 1;
    }

    let reports = run_verification(seed, &rates, random_chunks)?;
    if json {
        print_verification_json(seed, random_chunks, &reports);
    } else {
        for report in &reports {
            println!(
                "{} -> {} Hz: {} / {} output frames, max direct-reference error {:.3e}, chunk error {:.3e}, passband error {:.3} dB through {:.1} Hz, stopband attenuation {:.2} dB from {:.1} Hz, passed={}",
                report.input_rate,
                report.output_rate,
                report.actual_samples,
                report.expected_samples,
                report.max_abs_error,
                report.chunk_invariance_error,
                report.passband_error_db,
                report.passband_edge_hz,
                report.stopband_attenuation_db,
                report.stopband_edge_hz,
                report.passed
            );
        }
    }
    if let Some(report) = reports.iter().find(|report| !report.passed) {
        return Err(format!(
            "verification failed for {} -> {} Hz",
            report.input_rate, report.output_rate
        )
        .into());
    }
    Ok(())
}

fn run_bench(args: Vec<String>) -> Result<(), Box<dyn Error>> {
    let mut rates = DEFAULT_RATES.to_vec();
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--rates" => rates = parse_rates(next_value(&args, &mut index, "--rates")?)?,
            "--json" => json = true,
            option => return Err(format!("unknown bench option '{option}'").into()),
        }
        index += 1;
    }

    let reports = benchmark_rates(&rates)?;
    if json {
        print_benchmark_json(&reports);
    } else {
        for report in &reports {
            println!(
                "{} -> {} Hz: {:.0} samples/s, {} buffered bytes, passband error {:.3} dB through {:.1} Hz, stopband attenuation {:.2} dB from {:.1} Hz",
                report.input_rate,
                report.output_rate,
                report.samples_per_second,
                report.buffering_bytes,
                report.passband_error_db,
                report.passband_edge_hz,
                report.stopband_attenuation_db,
                report.stopband_edge_hz
            );
        }
    }
    Ok(())
}

fn run_convert(args: Vec<String>) -> Result<(), Box<dyn Error>> {
    if args.len() < 2 {
        return Err("convert requires INPUT.wav OUTPUT.wav and --rate OUTPUT_RATE".into());
    }
    let input = PathBuf::from(&args[0]);
    let output = PathBuf::from(&args[1]);
    let mut output_rate = None;
    let mut quality = Quality::HIGH_QUALITY;
    let mut index = 2;
    while index < args.len() {
        match args[index].as_str() {
            "--rate" => output_rate = Some(parse_value(&args, &mut index, "--rate")?),
            "--quality" => {
                let value = next_value(&args, &mut index, "--quality")?;
                quality = match value {
                    "high" => Quality::HIGH_QUALITY,
                    "balanced" => Quality::BALANCED,
                    _ => return Err("--quality must be 'high' or 'balanced'".into()),
                };
            }
            option => return Err(format!("unknown convert option '{option}'").into()),
        }
        index += 1;
    }
    let output_rate = output_rate.ok_or("convert requires --rate OUTPUT_RATE")?;
    wav_io::convert_wav(input, output, output_rate, quality)?;
    Ok(())
}

fn parse_value<T: std::str::FromStr>(
    args: &[String],
    index: &mut usize,
    option: &str,
) -> Result<T, Box<dyn Error>>
where
    T::Err: Error + 'static,
{
    next_value(args, index, option)?.parse().map_err(Into::into)
}

fn next_value<'a>(
    args: &'a [String],
    index: &mut usize,
    option: &str,
) -> Result<&'a str, Box<dyn Error>> {
    *index += 1;
    args.get(*index)
        .map(String::as_str)
        .ok_or_else(|| format!("{option} requires a value").into())
}

fn parse_rates(value: &str) -> Result<Vec<(u32, u32)>, Box<dyn Error>> {
    value
        .split(',')
        .map(|pair| {
            let (input, output) = pair
                .split_once(':')
                .ok_or_else(|| format!("invalid rate pair '{pair}', expected INPUT:OUTPUT"))?;
            if output.contains(':') {
                return Err(format!("invalid rate pair '{pair}', expected INPUT:OUTPUT").into());
            }
            let input_rate = input.parse::<u32>()?;
            let output_rate = output.parse::<u32>()?;
            if input_rate == 0 || output_rate == 0 {
                return Err("sample rates must be nonzero".into());
            }
            Ok((input_rate, output_rate))
        })
        .collect()
}

fn print_verification_json(seed: u64, random_chunks: bool, reports: &[RateVerification]) {
    println!("{{");
    println!("  \"seed\": {seed},");
    println!("  \"random_chunks\": {random_chunks},");
    println!("  \"rates\": [");
    for (index, report) in reports.iter().enumerate() {
        let comma = if index + 1 == reports.len() { "" } else { "," };
        println!(
            "    {{\"input_rate\": {}, \"output_rate\": {}, \"expected_samples\": {}, \"actual_samples\": {}, \"output_count_matches\": {}, \"max_abs_error\": {:.9e}, \"chunk_invariance_error\": {:.9e}, \"passband_error_db\": {:.6}, \"passband_edge_hz\": {:.3}, \"stopband_attenuation_db\": {:.6}, \"stopband_edge_hz\": {:.3}, \"passed\": {}}}{comma}",
            report.input_rate,
            report.output_rate,
            report.expected_samples,
            report.actual_samples,
            report.output_count_matches,
            report.max_abs_error,
            report.chunk_invariance_error,
            report.passband_error_db,
            report.passband_edge_hz,
            report.stopband_attenuation_db,
            report.stopband_edge_hz,
            report.passed
        );
    }
    println!("  ]");
    println!("}}");
}

fn print_benchmark_json(reports: &[BenchmarkReport]) {
    println!("{{\"rates\":[");
    for (index, report) in reports.iter().enumerate() {
        let comma = if index + 1 == reports.len() { "" } else { "," };
        println!(
            "  {{\"input_rate\": {}, \"output_rate\": {}, \"samples_per_second\": {:.3}, \"buffering_bytes\": {}, \"passband_error_db\": {:.6}, \"passband_edge_hz\": {:.3}, \"stopband_attenuation_db\": {:.6}, \"stopband_edge_hz\": {:.3}}}{comma}",
            report.input_rate,
            report.output_rate,
            report.samples_per_second,
            report.buffering_bytes,
            report.passband_error_db,
            report.passband_edge_hz,
            report.stopband_attenuation_db,
            report.stopband_edge_hz
        );
    }
    println!("]}}");
}

fn print_usage() {
    eprintln!(
        "Usage:\n  polyphase-fir-resampler verify [--seed N] [--rates IN:OUT,...] [--random-chunks] [--json]\n  polyphase-fir-resampler bench [--rates IN:OUT,...] [--json]\n  polyphase-fir-resampler convert INPUT.wav OUTPUT.wav --rate OUTPUT_RATE [--quality high|balanced]"
    );
}
