use int4_gemm_kernel::diagnostics;
use int4_gemm_kernel::gemm;
use int4_gemm_kernel::pack::{PackedWeights, QuantizationKind};
use int4_gemm_kernel::reference;
use std::env;
use std::hint::black_box;
use std::time::{Duration, Instant};

const DEFAULT_SHAPES: [(usize, usize, usize); 3] = [(7, 31, 9), (32, 127, 48), (64, 256, 96)];
const DEFAULT_GROUP_SIZE: usize = 32;
const DEFAULT_ITERATIONS: usize = 3;

#[derive(Clone, Copy)]
struct Options {
    group_size: usize,
    iterations: usize,
    seed: u64,
    kind: Option<QuantizationKind>,
}

fn main() {
    if let Err(message) = run() {
        eprintln!("error: {message}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "bench".to_owned());
    if command == "help" || command == "--help" || command == "-h" {
        print_help();
        return Ok(());
    }
    if command != "bench" && command != "demo" {
        return Err(format!(
            "unknown command `{command}`; use `bench`, `demo`, or `help`"
        ));
    }

    let mut options = Options {
        group_size: DEFAULT_GROUP_SIZE,
        iterations: DEFAULT_ITERATIONS,
        seed: 42,
        kind: None,
    };
    let mut dimensions = Vec::new();
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--group-size" => {
                options.group_size = parse_positive("--group-size", args.next())?;
            }
            "--iterations" => {
                options.iterations = parse_positive("--iterations", args.next())?;
            }
            "--seed" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value after `--seed`".to_owned())?;
                options.seed = value
                    .parse()
                    .map_err(|_| format!("invalid unsigned integer for --seed: `{value}`"))?;
            }
            "--kind" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value after `--kind`".to_owned())?;
                options.kind = Some(match value.as_str() {
                    "signed" => QuantizationKind::Signed,
                    "unsigned" => QuantizationKind::Unsigned,
                    _ => return Err(format!("unknown quantization kind `{value}`")),
                });
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown option `{value}`"));
            }
            value => dimensions.push(
                value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid matrix dimension `{value}`"))?,
            ),
        }
    }

    let shapes = if dimensions.is_empty() {
        if command == "demo" {
            vec![(7, 31, 9)]
        } else {
            DEFAULT_SHAPES.to_vec()
        }
    } else if dimensions.len() == 3 {
        vec![(dimensions[0], dimensions[1], dimensions[2])]
    } else {
        return Err("provide either no dimensions or exactly M K N".to_owned());
    };
    if options.group_size == 0 || options.iterations == 0 {
        return Err("group size and iteration count must be greater than zero".to_owned());
    }

    let kinds = options
        .kind
        .map(|kind| vec![kind])
        .unwrap_or_else(|| vec![QuantizationKind::Signed, QuantizationKind::Unsigned]);
    println!(
        "CPU INT4 GEMM benchmark, seed={}, group_size={}, iterations={}",
        options.seed, options.group_size, options.iterations
    );
    for (shape_index, &(m, k, n)) in shapes.iter().enumerate() {
        for (kind_index, &kind) in kinds.iter().enumerate() {
            let seed = options
                .seed
                .wrapping_add((shape_index as u64) << 32)
                .wrapping_add(kind_index as u64);
            benchmark_shape(m, k, n, options.group_size, options.iterations, seed, kind)?;
        }
    }
    Ok(())
}

fn parse_positive(flag: &str, value: Option<String>) -> Result<usize, String> {
    let value = value.ok_or_else(|| format!("missing value after `{flag}`"))?;
    let parsed = value
        .parse::<usize>()
        .map_err(|_| format!("invalid positive integer for {flag}: `{value}`"))?;
    if parsed == 0 {
        return Err(format!("{flag} must be greater than zero"));
    }
    Ok(parsed)
}

fn benchmark_shape(
    m: usize,
    k: usize,
    n: usize,
    group_size: usize,
    iterations: usize,
    seed: u64,
    kind: QuantizationKind,
) -> Result<(), String> {
    if m == 0 || k == 0 || n == 0 {
        return Err("matrix dimensions M, K, and N must be greater than zero".to_owned());
    }
    let weight_count = k
        .checked_mul(n)
        .ok_or_else(|| "K*N overflows addressable memory".to_owned())?;
    let input_count = m
        .checked_mul(k)
        .ok_or_else(|| "M*K overflows addressable memory".to_owned())?;
    let output_count = m
        .checked_mul(n)
        .ok_or_else(|| "M*N overflows addressable memory".to_owned())?;
    let operations = input_count
        .checked_mul(n)
        .and_then(|count| count.checked_mul(2))
        .ok_or_else(|| "operation count overflows addressable arithmetic".to_owned())?;

    let mut random = DeterministicRandom::new(seed);
    let source_weights = random_values(weight_count, &mut random)?;
    let input = random_values(input_count, &mut random)?;
    let original_bytes = weight_count
        .checked_mul(std::mem::size_of::<f32>())
        .ok_or_else(|| "weight memory size overflows addressable arithmetic".to_owned())?;

    let mut packed_weights = None;
    let pack_elapsed = time_repeated(iterations, || {
        let packed = PackedWeights::pack(&source_weights, k, n, group_size, kind)
            .map_err(|error| format!("weight packing failed: {error}"))?;
        black_box(packed.bytes());
        packed_weights = Some(packed);
        Ok(())
    })?;
    let packed_weights = packed_weights.ok_or_else(|| "packing produced no weights".to_owned())?;

    let mut result = None;
    let gemm_elapsed = time_repeated(iterations, || {
        let output = gemm::matmul(&input, &packed_weights, m, k, n)
            .map_err(|error| format!("tiled GEMM failed: {error}"))?;
        if output.len() != output_count {
            return Err(format!(
                "GEMM returned {} values for an expected output of {output_count}",
                output.len()
            ));
        }
        black_box(&output);
        result = Some(output);
        Ok(())
    })?;
    let result = result.ok_or_else(|| "GEMM produced no result".to_owned())?;
    let expected = reference::matmul(&input, &source_weights, m, k, n)
        .map_err(|error| format!("reference GEMM failed: {error}"))?;
    let error_stats = diagnostics::compare(&result, &expected)
        .map_err(|error| format!("diagnostic comparison failed: {error}"))?;

    let packed_bytes = packed_weights.bytes();
    let pack_seconds = pack_elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
    let gemm_seconds = gemm_elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
    let packed_mib = packed_bytes as f64 / (1024.0 * 1024.0);
    let original_mib = original_bytes as f64 / (1024.0 * 1024.0);
    let pack_mvalues = weight_count as f64 * iterations as f64 / pack_seconds / 1.0e6;
    let pack_mib_s = original_bytes as f64 * iterations as f64 / pack_seconds / (1024.0 * 1024.0);
    let gemm_gflops = operations as f64 * iterations as f64 / gemm_seconds / 1.0e9;

    println!(
        "{} MxKxN={m}x{k}x{n} group={group_size} iters={iterations} | pack={:.3} ms, {:.2} Mvalues/s, {:.2} MiB/s | gemm={:.3} ms, {:.3} GFLOP/s | weights={packed_mib:.3} MiB packed / {original_mib:.3} MiB f32 ({packed_bytes} bytes) | error={error_stats:?}",
        kind_name(kind),
        pack_elapsed.as_secs_f64() * 1000.0 / iterations as f64,
        pack_mvalues,
        pack_mib_s,
        gemm_elapsed.as_secs_f64() * 1000.0 / iterations as f64,
        gemm_gflops,
    );
    Ok(())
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

fn random_values(length: usize, random: &mut DeterministicRandom) -> Result<Vec<f32>, String> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(length)
        .map_err(|error| format!("cannot allocate {length} f32 values: {error}"))?;
    values.extend((0..length).map(|_| random.next_f32()));
    Ok(values)
}

struct DeterministicRandom {
    state: u64,
}

impl DeterministicRandom {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_f32(&mut self) -> f32 {
        self.state = self
            .state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let mantissa = (self.state >> 40) as u32;
        (mantissa as f32 / ((1u32 << 24) - 1) as f32) * 2.0 - 1.0
    }
}

fn kind_name(kind: QuantizationKind) -> &'static str {
    match kind {
        QuantizationKind::Signed => "signed-int4",
        QuantizationKind::Unsigned => "unsigned-int4",
    }
}

fn print_help() {
    println!(
        "Usage:\n  int4-gemm-kernel [bench] [M K N] [--iterations N] [--group-size N] [--seed N] [--kind signed|unsigned]\n  int4-gemm-kernel demo [--iterations N] [--seed N]\n  int4-gemm-kernel help\n\nWith no dimensions, bench measures three representative shapes including odd K/N tails. Both signed and unsigned INT4 are measured unless --kind selects one. The harness reports packing rate, GEMM GFLOP/s, packed weight footprint, and error statistics against the high-precision reference."
    );
}
