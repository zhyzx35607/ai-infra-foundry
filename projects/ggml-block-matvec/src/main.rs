use ggml_block_matvec::{
    dequantize_matrix, matvec_dequantized_reference, matvec_fused, QuantFormat, BLOCK_LEN,
    MAX_ELEMENTS, MAX_WORKERS,
};
use std::env;
use std::time::{Duration, Instant};

const VERIFY_ABS_TOL: f32 = 1.0e-5;
const VERIFY_REL_TOL: f32 = 2.0e-5;

#[derive(Clone, Copy)]
struct Options {
    seed: u64,
    rows: usize,
    cols: usize,
    workers: usize,
    iterations: usize,
}

fn main() {
    if let Err(message) = run() {
        eprintln!("error: {message}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        print_help();
        return Err("expected `verify` or `bench`".into());
    };
    if command == "--help" || command == "-h" || command == "help" {
        print_help();
        return Ok(());
    }
    if command != "verify" && command != "bench" {
        return Err(format!(
            "unknown command `{command}`; use `verify` or `bench`"
        ));
    }

    let mut options = Options {
        seed: 42,
        rows: 512,
        cols: 2048,
        workers: std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1)
            .min(MAX_WORKERS),
        iterations: 5,
    };
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value after `{flag}`"))?;
        match flag.as_str() {
            "--seed" => {
                options.seed = value
                    .parse()
                    .map_err(|_| format!("invalid unsigned integer for --seed: `{value}`"))?
            }
            "--rows" => {
                options.rows = value
                    .parse()
                    .map_err(|_| format!("invalid positive integer for --rows: `{value}`"))?
            }
            "--cols" => {
                options.cols = value
                    .parse()
                    .map_err(|_| format!("invalid positive integer for --cols: `{value}`"))?
            }
            "--workers" => {
                options.workers = value
                    .parse()
                    .map_err(|_| format!("invalid positive integer for --workers: `{value}`"))?
            }
            "--iterations" => {
                options.iterations = value
                    .parse()
                    .map_err(|_| format!("invalid positive integer for --iterations: `{value}`"))?
            }
            _ => return Err(format!("unknown option `{flag}`")),
        }
    }
    validate_options(options)?;

    match command.as_str() {
        "verify" => verify(options),
        "bench" => benchmark(options),
        _ => unreachable!(),
    }
}

fn validate_options(options: Options) -> Result<(), String> {
    if options.rows == 0 || options.cols == 0 {
        return Err("rows and cols must be greater than zero".into());
    }
    if !options.cols.is_multiple_of(BLOCK_LEN) {
        return Err(format!("cols must be a multiple of {BLOCK_LEN}"));
    }
    if options
        .rows
        .checked_mul(options.cols)
        .is_none_or(|n| n > MAX_ELEMENTS)
    {
        return Err(format!(
            "matrix exceeds the CLI limit of {MAX_ELEMENTS} elements"
        ));
    }
    if options.workers == 0 {
        return Err("workers must be greater than zero".into());
    }
    if options.iterations == 0 {
        return Err("iterations must be greater than zero".into());
    }
    Ok(())
}

fn verify(options: Options) -> Result<(), String> {
    println!(
        "verify seed={} rows={} cols={} workers={} (abs_tol={VERIFY_ABS_TOL}, rel_tol={VERIFY_REL_TOL})",
        options.seed, options.rows, options.cols, options.workers
    );
    verify_golden_blocks()?;
    verify_truncation_rejection()?;

    let vector = seeded_vector(options.seed ^ 0x6a09_e667_f3bc_c909, options.cols);
    for format in [QuantFormat::Q4_0, QuantFormat::Q8_0] {
        let packed = seeded_matrix(options.seed, options.rows, options.cols, format);
        let fused = matvec_fused(
            format,
            &packed,
            &vector,
            options.rows,
            options.cols,
            options.workers,
        )
        .map_err(|error| format!("{} fused kernel failed: {error}", format.name()))?;
        let reference =
            matvec_dequantized_reference(format, &packed, &vector, options.rows, options.cols)
                .map_err(|error| format!("{} decoded reference failed: {error}", format.name()))?;
        let (max_abs, max_rel) = compare(&fused, &reference)?;
        println!(
            "{}: PASS decoded-weight comparison (max_abs={max_abs:.3e}, max_rel={max_rel:.3e})",
            format.name()
        );
    }
    Ok(())
}

fn verify_golden_blocks() -> Result<(), String> {
    // d=0.5 in little-endian binary16. Q4_0 stores q[0..16] in low
    // nibbles and q[16..32] in high nibbles, with decoded value d*(q-8).
    let mut q4 = vec![0x00, 0x38];
    for index in 0..16u8 {
        q4.push(index | ((15 - index) << 4));
    }
    let q4_decoded = dequantize_matrix(QuantFormat::Q4_0, &q4, 1, BLOCK_LEN)
        .map_err(|error| format!("Q4_0 golden decode failed: {error}"))?;
    for (index, &decoded) in q4_decoded.iter().enumerate() {
        let code = if index < 16 {
            index as f32
        } else {
            (31 - index) as f32
        };
        let expected = (code - 8.0) * 0.5;
        if (decoded - expected).abs() > VERIFY_ABS_TOL {
            return Err(format!(
                "Q4_0 golden element {index} decoded to {}, expected {expected}",
                decoded
            ));
        }
    }
    let q4_sum = matvec_fused(QuantFormat::Q4_0, &q4, &[1.0; BLOCK_LEN], 1, BLOCK_LEN, 1)
        .map_err(|error| format!("Q4_0 golden block failed: {error}"))?[0];
    // Both Q4_0 halves contain the codes 0..15, whose centered sum is -8.
    let q4_expected = -8.0;
    if (q4_sum - q4_expected).abs() > VERIFY_ABS_TOL {
        return Err(format!(
            "Q4_0 golden block decoded to {q4_sum}, expected {q4_expected}"
        ));
    }

    // d=0.25 in little-endian binary16; Q8_0 stores signed int8 values.
    let mut q8 = vec![0x00, 0x34];
    q8.extend((-16i8..16).map(|value| value as u8));
    let q8_decoded = dequantize_matrix(QuantFormat::Q8_0, &q8, 1, BLOCK_LEN)
        .map_err(|error| format!("Q8_0 golden decode failed: {error}"))?;
    for (index, decoded) in q8_decoded.iter().enumerate() {
        let expected = (index as f32 - 16.0) * 0.25;
        if (*decoded - expected).abs() > VERIFY_ABS_TOL {
            return Err(format!(
                "Q8_0 golden element {index} decoded to {decoded}, expected {expected}"
            ));
        }
    }
    let q8_sum = matvec_fused(QuantFormat::Q8_0, &q8, &[1.0; BLOCK_LEN], 1, BLOCK_LEN, 1)
        .map_err(|error| format!("Q8_0 golden block failed: {error}"))?[0];
    // The integer sequence -16..15 sums to -16; multiplying by d=0.25 gives -4.
    let q8_expected = -4.0;
    if (q8_sum - q8_expected).abs() > VERIFY_ABS_TOL {
        return Err(format!(
            "Q8_0 golden block decoded to {q8_sum}, expected {q8_expected}"
        ));
    }
    println!("golden blocks: PASS (Q4_0 sum={q4_sum}, Q8_0 sum={q8_sum})");
    Ok(())
}

fn verify_truncation_rejection() -> Result<(), String> {
    for format in [QuantFormat::Q4_0, QuantFormat::Q8_0] {
        let truncated = vec![0; format.block_bytes() - 1];
        if matvec_fused(format, &truncated, &[0.0; BLOCK_LEN], 1, BLOCK_LEN, 1).is_ok() {
            return Err(format!("{} accepted a truncated block", format.name()));
        }
    }
    println!("truncated blocks: PASS (both formats rejected 1-byte-short inputs)");
    Ok(())
}

fn benchmark(options: Options) -> Result<(), String> {
    let vector = seeded_vector(options.seed ^ 0x6a09_e667_f3bc_c909, options.cols);
    println!(
        "bench seed={} rows={} cols={} workers={} iterations={}",
        options.seed, options.rows, options.cols, options.workers, options.iterations
    );
    for format in [QuantFormat::Q4_0, QuantFormat::Q8_0] {
        let packed = seeded_matrix(options.seed, options.rows, options.cols, format);
        let expected =
            matvec_dequantized_reference(format, &packed, &vector, options.rows, options.cols)
                .map_err(|error| format!("{} decoded reference failed: {error}", format.name()))?;
        let actual = matvec_fused(
            format,
            &packed,
            &vector,
            options.rows,
            options.cols,
            options.workers,
        )
        .map_err(|error| format!("{} fused kernel failed: {error}", format.name()))?;
        compare(&actual, &expected)?;

        // Warm up both paths before measuring. The reference materializes the
        // decoded f32 matrix for every call, matching dequantize-then-multiply.
        let _ = matvec_fused(
            format,
            &packed,
            &vector,
            options.rows,
            options.cols,
            options.workers,
        )
        .map_err(|error| format!("{} fused warm-up failed: {error}", format.name()))?;
        let _ = matvec_dequantized_reference(format, &packed, &vector, options.rows, options.cols)
            .map_err(|error| format!("{} reference warm-up failed: {error}", format.name()))?;
        let fused_time = time_repeated(options.iterations, || {
            matvec_fused(
                format,
                &packed,
                &vector,
                options.rows,
                options.cols,
                options.workers,
            )
            .map(std::hint::black_box)
            .map(|_| ())
            .map_err(|error| error.to_string())
        })?;
        let reference_time = time_repeated(options.iterations, || {
            matvec_dequantized_reference(format, &packed, &vector, options.rows, options.cols)
                .map(std::hint::black_box)
                .map(|_| ())
                .map_err(|error| error.to_string())
        })?;
        let operations = 2.0 * options.rows as f64 * options.cols as f64;
        let fused_gflops =
            operations * options.iterations as f64 / fused_time.as_secs_f64() / 1.0e9;
        let reference_gflops =
            operations * options.iterations as f64 / reference_time.as_secs_f64() / 1.0e9;
        let packed_mib = packed.len() as f64 / (1024.0 * 1024.0);
        println!(
            "{}: fused={:.3} ms ({fused_gflops:.3} GFLOP/s), dequantize-then-multiply={:.3} ms ({reference_gflops:.3} GFLOP/s), packed={packed_mib:.2} MiB, speedup={:.2}x",
            format.name(),
            fused_time.as_secs_f64() * 1000.0 / options.iterations as f64,
            reference_time.as_secs_f64() * 1000.0 / options.iterations as f64,
            reference_time.as_secs_f64() / fused_time.as_secs_f64()
        );
    }
    Ok(())
}

fn compare(actual: &[f32], expected: &[f32]) -> Result<(f32, f32), String> {
    if actual.len() != expected.len() {
        return Err(format!(
            "result length mismatch: got {}, expected {}",
            actual.len(),
            expected.len()
        ));
    }
    let mut max_abs = 0.0f32;
    let mut max_rel = 0.0f32;
    for (index, (&got, &want)) in actual.iter().zip(expected).enumerate() {
        if !got.is_finite() || !want.is_finite() {
            return Err(format!(
                "non-finite result at row {index}: got {got}, expected {want}"
            ));
        }
        let abs = (got - want).abs();
        let rel = abs / want.abs().max(1.0e-12);
        max_abs = max_abs.max(abs);
        max_rel = max_rel.max(rel);
        if abs > VERIFY_ABS_TOL + VERIFY_REL_TOL * want.abs() {
            return Err(format!(
                "mismatch at row {index}: got {got}, expected {want}, abs_error={abs:.3e}"
            ));
        }
    }
    Ok((max_abs, max_rel))
}

fn time_repeated<F>(iterations: usize, mut operation: F) -> Result<Duration, String>
where
    F: FnMut() -> Result<(), String>,
{
    let start = Instant::now();
    for _ in 0..iterations {
        operation()?;
    }
    Ok(start.elapsed())
}

fn seeded_vector(seed: u64, cols: usize) -> Vec<f32> {
    let mut rng = SplitMix64::new(seed);
    (0..cols).map(|_| rng.unit_f32() * 2.0 - 1.0).collect()
}

fn seeded_matrix(seed: u64, rows: usize, cols: usize, format: QuantFormat) -> Vec<u8> {
    let blocks_per_row = cols / BLOCK_LEN;
    let mut rng = SplitMix64::new(seed ^ format_salt(format));
    let mut packed = Vec::with_capacity(rows * blocks_per_row * format.block_bytes());
    let mut values = [0.0f32; BLOCK_LEN];
    for _ in 0..rows * blocks_per_row {
        for value in &mut values {
            *value = rng.unit_f32() * 2.0 - 1.0;
        }
        match format {
            QuantFormat::Q4_0 => encode_q4_block(&values, &mut packed),
            QuantFormat::Q8_0 => encode_q8_block(&values, &mut packed),
        }
    }
    packed
}

fn format_salt(format: QuantFormat) -> u64 {
    match format {
        QuantFormat::Q4_0 => 0x510e_527f_ade6_82d1,
        QuantFormat::Q8_0 => 0x9b05_688c_2b3e_6c1f,
    }
}

fn encode_q4_block(values: &[f32; BLOCK_LEN], output: &mut Vec<u8>) {
    let max_abs = values.iter().fold(0.0f32, |m, value| m.max(value.abs()));
    let scale = max_abs / 8.0;
    output.extend_from_slice(&f32_to_f16(scale).to_le_bytes());
    let mut codes = [0u8; BLOCK_LEN];
    if scale != 0.0 {
        for (code, value) in codes.iter_mut().zip(values) {
            let quantized = (value / scale).round().clamp(-8.0, 7.0) as i8;
            *code = (quantized + 8) as u8;
        }
    } else {
        codes.fill(8);
    }
    for (&low, &high) in codes[..16].iter().zip(&codes[16..]) {
        output.push(low | (high << 4));
    }
}

fn encode_q8_block(values: &[f32; BLOCK_LEN], output: &mut Vec<u8>) {
    let max_abs = values.iter().fold(0.0f32, |m, value| m.max(value.abs()));
    let scale = max_abs / 127.0;
    output.extend_from_slice(&f32_to_f16(scale).to_le_bytes());
    if scale == 0.0 {
        output.extend_from_slice(&[0; BLOCK_LEN]);
    } else {
        output.extend(
            values
                .iter()
                .map(|value| (value / scale).round().clamp(-127.0, 127.0) as i8 as u8),
        );
    }
}

fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32;
    let mantissa = bits & 0x7f_ffff;
    if exponent == 0xff {
        return sign | if mantissa == 0 { 0x7c00 } else { 0x7e00 };
    }
    let half_exponent = exponent - 127 + 15;
    if half_exponent >= 31 {
        return sign | 0x7c00;
    }
    if half_exponent <= 0 {
        if half_exponent < -10 {
            return sign;
        }
        let significand = mantissa | 0x80_0000;
        let shift = 14 - half_exponent;
        let mut result = (significand >> shift) as u16;
        let remainder = significand & ((1u32 << shift) - 1);
        let halfway = 1u32 << (shift - 1);
        if remainder > halfway || (remainder == halfway && result & 1 != 0) {
            result += 1;
        }
        return sign | result;
    }
    let mut result = ((half_exponent as u16) << 10) | (mantissa >> 13) as u16;
    let remainder = mantissa & 0x1fff;
    if remainder > 0x1000 || (remainder == 0x1000 && result & 1 != 0) {
        result += 1;
        if result & 0x7c00 == 0x7c00 {
            return sign | 0x7c00;
        }
    }
    sign | result
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn unit_f32(&mut self) -> f32 {
        let mantissa = (self.next_u64() >> 40) as u32;
        mantissa as f32 / ((1u32 << 24) - 1) as f32
    }
}

fn print_help() {
    println!(
        "Usage:\n  ggml-block-matvec verify [--seed N] [--rows N] [--cols N] [--workers N]\n  ggml-block-matvec bench [--seed N] [--rows N] [--cols N] [--workers N] [--iterations N]\n\nDefaults: seed=42, rows=512, cols=2048, workers=available CPU count, iterations=5.\nCols must be a positive multiple of 32; at most 16,777,216 matrix elements are allowed.\nCorrectness tolerance: abs_error <= 1e-5 + 2e-5 * abs(reference)."
    );
}
