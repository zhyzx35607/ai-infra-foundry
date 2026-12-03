use grouped_lora_executor::{
    dense_oracle, execute_into, low_rank_scratch_bound, AdapterBank, LoraAdapter, MatrixView2,
    Scratch, SelectionBatch, WeightedAdapter,
};
use std::env;
use std::error::Error;
use std::time::{Duration, Instant};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        print_usage();
        return Err("missing command".into());
    };
    let options = parse_options(args.collect())?;
    match command.as_str() {
        "verify-bench" => {
            reject_unknown_options(&options, &["seed", "cases", "relative-tolerance"])?;
            let seed = option(&options, "seed", 177_u64)?;
            let cases = option(&options, "cases", 200_usize)?;
            let tolerance = option(&options, "relative-tolerance", 0.0001_f32)?;
            if cases == 0 || !tolerance.is_finite() || tolerance < 0.0 {
                return Err(
                    "cases must be positive and relative-tolerance must be finite and nonnegative"
                        .into(),
                );
            }
            verify_bench(seed, cases, tolerance)
        }
        "bench" => {
            reject_unknown_options(&options, &["seed", "iterations"])?;
            let seed = option(&options, "seed", 177_u64)?;
            let iterations = option(&options, "iterations", 10_usize)?;
            if iterations == 0 {
                return Err("iterations must be positive".into());
            }
            run_bench(seed, iterations)
        }
        "help" | "--help" | "-h" => {
            print_usage();
            Ok(())
        }
        _ => {
            print_usage();
            Err(format!("unknown command `{command}`").into())
        }
    }
}

fn parse_options(args: Vec<String>) -> Result<Vec<(String, String)>, Box<dyn Error>> {
    let mut result = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let name = args[index]
            .strip_prefix("--")
            .ok_or_else(|| {
                format!(
                    "expected an option beginning with `--`, got `{}`",
                    args[index]
                )
            })?
            .to_owned();
        if name.is_empty() {
            return Err("option name cannot be empty".into());
        }
        let value = args
            .get(index + 1)
            .ok_or_else(|| format!("missing value for `--{name}`"))?
            .clone();
        if value.starts_with("--") {
            return Err(format!("missing value for `--{name}`").into());
        }
        if result.iter().any(|(present, _)| present == &name) {
            return Err(format!("duplicate option `--{name}`").into());
        }
        result.push((name, value));
        index += 2;
    }
    Ok(result)
}

fn reject_unknown_options(
    options: &[(String, String)],
    allowed: &[&str],
) -> Result<(), Box<dyn Error>> {
    for (name, _) in options {
        if !allowed.contains(&name.as_str()) {
            return Err(format!("unknown option `--{name}`").into());
        }
    }
    Ok(())
}

fn option<T: std::str::FromStr>(
    options: &[(String, String)],
    name: &str,
    default: T,
) -> Result<T, Box<dyn Error>>
where
    T::Err: Error + 'static,
{
    match options.iter().find(|(key, _)| key == name) {
        Some((_, value)) => Ok(value.parse::<T>()?),
        None => Ok(default),
    }
}

fn print_usage() {
    eprintln!(
        "Usage:\n  grouped-lora-executor verify-bench [--seed N] [--cases N] [--relative-tolerance F]\n  grouped-lora-executor bench [--seed N] [--iterations N]"
    );
}

fn verify_bench(seed: u64, cases: usize, tolerance: f32) -> Result<(), Box<dyn Error>> {
    verify_scatter_order()?;
    verify_dimension_rejection()?;
    let mut rng = Rng::new(seed);
    let mut largest_scaled_error = 0.0_f32;
    let mut largest_scratch_ratio = 0.0_f64;

    for case in 0..cases {
        let batch = rng.range(1, 11);
        let input_dim = rng.range(1, 9);
        let output_dim = rng.range(1, 9);
        let adapter_count = rng.range(1, 6);
        let problem = Problem::new(
            &mut rng,
            batch,
            input_dim,
            output_dim,
            adapter_count,
            0,
            None,
        )?;
        let (input, base, bank) = problem.views()?;

        let bound = low_rank_scratch_bound(batch, problem.max_rank, problem.selection_count);
        let mut scratch = Scratch::new(bound);
        let mut actual = vec![0.0; batch * output_dim];
        let stats = execute_into(
            input,
            base,
            &bank,
            &problem.selections,
            &mut scratch,
            &mut actual,
        )?;
        if stats.peak_scratch_bytes > bound {
            return Err(format!(
                "case {case}: scratch use {} exceeded declared low-rank bound {bound}",
                stats.peak_scratch_bytes
            )
            .into());
        }

        let oracle_limit = input_dim * output_dim * std::mem::size_of::<f32>();
        let oracle = dense_oracle(input, base, &bank, &problem.selections, oracle_limit)?;
        if oracle.scratch_bytes > oracle_limit {
            return Err(format!(
                "case {case}: dense oracle scratch use {} exceeded limit {oracle_limit}",
                oracle.scratch_bytes
            )
            .into());
        }
        let scaled_error = compare(&actual, &oracle.output)?;
        largest_scaled_error = largest_scaled_error.max(scaled_error);
        if scaled_error > tolerance {
            return Err(format!(
                "case {case}: scaled relative error {scaled_error:.8e} exceeded tolerance {tolerance:.8e}"
            )
            .into());
        }
        let ratio = if bound == 0 {
            0.0
        } else {
            stats.peak_scratch_bytes as f64 / bound as f64
        };
        largest_scratch_ratio = largest_scratch_ratio.max(ratio);
    }

    println!(
        "verified {cases} seeded cases; scatter order and dimension rejection passed; max scaled relative error={largest_scaled_error:.8e}; max scratch/bound={largest_scratch_ratio:.4}"
    );
    Ok(())
}

fn verify_scatter_order() -> Result<(), Box<dyn Error>> {
    let input_data = [1.0, 10.0, 100.0];
    let base_data = [1.0, -1.0];
    let a0_data = [1.0];
    let b0_data = [2.0, 0.0];
    let a1_data = [1.0];
    let b1_data = [0.0, 3.0];
    let input = MatrixView2::new(3, 1, &input_data)?;
    let base = MatrixView2::new(1, 2, &base_data)?;
    let factors = [
        (1, a0_data.to_vec(), b0_data.to_vec()),
        (1, a1_data.to_vec(), b1_data.to_vec()),
    ];
    let adapters = factors
        .iter()
        .map(|(rank, a, b)| {
            LoraAdapter::new(
                MatrixView2::new(1, *rank, a)?,
                MatrixView2::new(*rank, 2, b)?,
                1.0,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let bank = AdapterBank::new(1, 2, adapters)?;
    let selections = SelectionBatch::new(vec![
        vec![WeightedAdapter {
            index: 0,
            weight: 0.5,
        }],
        vec![WeightedAdapter {
            index: 1,
            weight: 2.0,
        }],
        vec![],
    ])?;
    let mut scratch = Scratch::new(4096);
    let mut actual = [0.0; 6];
    execute_into(input, base, &bank, &selections, &mut scratch, &mut actual)?;
    let expected = [2.0, -1.0, 10.0, 50.0, 100.0, -100.0];
    if actual != expected {
        return Err(format!("row scatter mismatch: expected {expected:?}, got {actual:?}").into());
    }
    Ok(())
}

fn verify_dimension_rejection() -> Result<(), Box<dyn Error>> {
    if MatrixView2::new(2, 2, &[1.0, 2.0]).is_ok() {
        return Err("invalid tensor storage dimensions were accepted".into());
    }
    let input_data = [1.0, 2.0];
    let base_data = [1.0];
    let a_data = [1.0];
    let b_data = [1.0];
    let input = MatrixView2::new(2, 1, &input_data)?;
    let base = MatrixView2::new(1, 1, &base_data)?;
    let adapter = LoraAdapter::new(
        MatrixView2::new(1, 1, &a_data)?,
        MatrixView2::new(1, 1, &b_data)?,
        1.0,
    )?;
    let bank = AdapterBank::new(1, 1, vec![adapter])?;
    let selections = SelectionBatch::new(vec![vec![]])?;
    let mut scratch = Scratch::new(4096);
    let mut output = [0.0; 2];
    if execute_into(input, base, &bank, &selections, &mut scratch, &mut output).is_ok() {
        return Err("batch/selection dimension mismatch was accepted".into());
    }
    Ok(())
}

fn run_bench(seed: u64, iterations: usize) -> Result<(), Box<dyn Error>> {
    println!("CPU reference low-rank execution; results describe these shapes and this host, with no universal speedup claim.");
    println!("batch,rank,adapters,mixture_width,max_abs_error,max_scaled_relative_error,rows_per_second,grouping_overhead_percent,peak_scratch_bytes,dense_oracle_scratch_bytes");
    let mut rng = Rng::new(seed);
    for batch in [8, 32, 64] {
        for rank in [2, 8] {
            for adapter_count in [2, 4, 8] {
                for mixture_width in [1, 2, 4]
                    .into_iter()
                    .filter(|width| *width <= adapter_count)
                {
                    let width = mixture_width;
                    let input_dim = 32;
                    let output_dim = 24;
                    let problem = Problem::new(
                        &mut rng,
                        batch,
                        input_dim,
                        output_dim,
                        adapter_count,
                        rank,
                        Some(width),
                    )?;
                    let (input, base, bank) = problem.views()?;
                    let bound =
                        low_rank_scratch_bound(batch, problem.max_rank, problem.selection_count);
                    let mut scratch = Scratch::new(bound);
                    let mut output = vec![0.0; batch * output_dim];
                    let start = Instant::now();
                    let mut grouping_time = Duration::ZERO;
                    let mut peak_scratch_bytes = 0;
                    for _ in 0..iterations {
                        let stats = execute_into(
                            input,
                            base,
                            &bank,
                            &problem.selections,
                            &mut scratch,
                            &mut output,
                        )?;
                        grouping_time += stats.grouping_time;
                        peak_scratch_bytes = peak_scratch_bytes.max(stats.peak_scratch_bytes);
                    }
                    let elapsed = start.elapsed();
                    let oracle_limit = input_dim * output_dim * std::mem::size_of::<f32>();
                    let oracle =
                        dense_oracle(input, base, &bank, &problem.selections, oracle_limit)?;
                    let max_abs = max_absolute_error(&output, &oracle.output)?;
                    let scaled_relative = compare(&output, &oracle.output)?;
                    let seconds = elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
                    let throughput = iterations as f64 * batch as f64 / seconds;
                    let grouping_percent = 100.0 * grouping_time.as_secs_f64() / seconds;
                    println!(
                        "{batch},{rank},{adapter_count},{width},{max_abs:.8e},{scaled_relative:.8e},{throughput:.2},{grouping_percent:.3},{peak_scratch_bytes},{}",
                        oracle.scratch_bytes
                    );
                }
            }
        }
    }
    Ok(())
}

struct FactorStorage {
    rank: usize,
    a: Vec<f32>,
    b: Vec<f32>,
}

struct Problem {
    batch: usize,
    input_dim: usize,
    output_dim: usize,
    input: Vec<f32>,
    base: Vec<f32>,
    factors: Vec<FactorStorage>,
    selections: SelectionBatch,
    max_rank: usize,
    selection_count: usize,
}

impl Problem {
    fn new(
        rng: &mut Rng,
        batch: usize,
        input_dim: usize,
        output_dim: usize,
        adapter_count: usize,
        rank_seed: usize,
        fixed_width: Option<usize>,
    ) -> Result<Self, Box<dyn Error>> {
        let input = random_values(rng, batch * input_dim);
        let base = random_values(rng, input_dim * output_dim);
        let mut factors = Vec::with_capacity(adapter_count);
        for _ in 0..adapter_count {
            let rank = if rank_seed == 0 {
                rng.range(1, 7)
            } else {
                rank_seed
            };
            factors.push(FactorStorage {
                rank,
                a: random_values(rng, input_dim * rank),
                b: random_values(rng, rank * output_dim),
            });
        }

        let mut rows = Vec::with_capacity(batch);
        let mut selection_count = 0;
        for _ in 0..batch {
            let width = fixed_width.unwrap_or_else(|| rng.range(0, adapter_count.min(4) + 1));
            let mut indices: Vec<usize> = (0..adapter_count).collect();
            for i in (1..indices.len()).rev() {
                let j = rng.range(0, i + 1);
                indices.swap(i, j);
            }
            let mut row = Vec::with_capacity(width);
            for index in indices.into_iter().take(width) {
                row.push(WeightedAdapter {
                    index,
                    weight: rng.value(),
                });
            }
            selection_count += row.len();
            rows.push(row);
        }
        let max_rank = factors.iter().map(|factor| factor.rank).max().unwrap_or(0);
        Ok(Self {
            batch,
            input_dim,
            output_dim,
            input,
            base,
            factors,
            selections: SelectionBatch::new(rows)?,
            max_rank,
            selection_count,
        })
    }

    fn views(&self) -> Result<(MatrixView2<'_>, MatrixView2<'_>, AdapterBank<'_>), Box<dyn Error>> {
        let input = MatrixView2::new(self.batch, self.input_dim, &self.input)?;
        let base = MatrixView2::new(self.input_dim, self.output_dim, &self.base)?;
        let adapters = self
            .factors
            .iter()
            .map(|factor| {
                LoraAdapter::new(
                    MatrixView2::new(self.input_dim, factor.rank, &factor.a)?,
                    MatrixView2::new(factor.rank, self.output_dim, &factor.b)?,
                    0.75,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok((
            input,
            base,
            AdapterBank::new(self.input_dim, self.output_dim, adapters)?,
        ))
    }
}

fn random_values(rng: &mut Rng, count: usize) -> Vec<f32> {
    (0..count).map(|_| rng.value()).collect()
}

fn max_absolute_error(left: &[f32], right: &[f32]) -> Result<f32, Box<dyn Error>> {
    if left.len() != right.len() {
        return Err(format!("output lengths differ: {} and {}", left.len(), right.len()).into());
    }
    Ok(left
        .iter()
        .zip(right)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max))
}

fn compare(actual: &[f32], expected: &[f32]) -> Result<f32, Box<dyn Error>> {
    if actual.len() != expected.len() {
        return Err(format!(
            "output lengths differ: {} and {}",
            actual.len(),
            expected.len()
        )
        .into());
    }
    let mut max_scaled_relative = 0.0_f32;
    for (actual, expected) in actual.iter().zip(expected) {
        let error = (actual - expected).abs();
        if !actual.is_finite() || !expected.is_finite() {
            return Err("execution produced a non-finite output".into());
        }
        max_scaled_relative = max_scaled_relative.max(error / (1.0 + expected.abs()));
    }
    Ok(max_scaled_relative)
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, lower: usize, upper_exclusive: usize) -> usize {
        lower + (self.next_u64() as usize % (upper_exclusive - lower))
    }

    fn value(&mut self) -> f32 {
        let unit = (self.next_u64() >> 40) as f32 / ((1_u32 << 24) as f32);
        (unit * 2.0 - 1.0) * 0.25
    }
}
