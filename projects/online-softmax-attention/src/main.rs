use online_softmax_attention::{
    dense_attention, tiled_attention, AttentionInput, AttentionShape, KernelConfig,
};
use std::env;
use std::error::Error;
use std::time::Instant;

const VERIFY_ATOL: f64 = 3.0e-5;
const VERIFY_RTOL: f64 = 3.0e-5;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        eprintln!("usage: online-softmax-attention verify [--seed N] [--cases N]");
        eprintln!(
            "       online-softmax-attention bench [--lengths N,N,...] [--head-dim N] [--tile N]"
        );
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut arguments = env::args().skip(1);
    let command = arguments.next().ok_or("expected 'verify' or 'bench'")?;
    let options = parse_options(arguments.collect())?;
    match command.as_str() {
        "verify" => verify(&options),
        "bench" => benchmark(&options),
        other => Err(format!("unknown command '{other}'").into()),
    }
}

fn parse_options(arguments: Vec<String>) -> Result<Vec<(String, String)>, Box<dyn Error>> {
    if !arguments.len().is_multiple_of(2) {
        return Err("options require a name and value".into());
    }
    let mut options = Vec::with_capacity(arguments.len() / 2);
    for pair in arguments.as_slice().as_chunks::<2>().0 {
        if !pair[0].starts_with("--") || pair[0].len() == 2 {
            return Err(format!("invalid option '{}': expected --name", pair[0]).into());
        }
        let name = pair[0][2..].to_owned();
        if options.iter().any(|(existing, _)| existing == &name) {
            return Err(format!("option '--{name}' was specified more than once").into());
        }
        options.push((name, pair[1].clone()));
    }
    Ok(options)
}

fn option_value<'a>(
    options: &'a [(String, String)],
    name: &str,
    default: &'a str,
) -> Result<&'a str, Box<dyn Error>> {
    match options.iter().find(|(option, _)| option == name) {
        Some((_, value)) => Ok(value),
        None => Ok(default),
    }
}

fn reject_unknown_options(
    options: &[(String, String)],
    allowed: &[&str],
) -> Result<(), Box<dyn Error>> {
    if let Some((name, _)) = options
        .iter()
        .find(|(name, _)| !allowed.contains(&name.as_str()))
    {
        return Err(format!("unknown option '--{name}'").into());
    }
    Ok(())
}

fn parse_usize(value: &str, name: &str) -> Result<usize, Box<dyn Error>> {
    let parsed = value
        .parse::<usize>()
        .map_err(|_| format!("--{name} must be a nonnegative integer, got '{value}'"))?;
    Ok(parsed)
}

fn verify(options: &[(String, String)]) -> Result<(), Box<dyn Error>> {
    reject_unknown_options(options, &["seed", "cases"])?;
    let seed = parse_usize(option_value(options, "seed", "45")?, "seed")? as u64;
    let cases = parse_usize(option_value(options, "cases", "200")?, "cases")?;
    if cases == 0 {
        return Err("--cases must be positive".into());
    }

    let mut rng = Rng::new(seed);
    let mut maximum_absolute_error = 0.0_f64;
    let mut maximum_relative_error = 0.0_f64;
    let mut peak_scratch = 0_usize;
    let mut largest_dense_score_bytes = 0_usize;

    for case in 0..cases {
        let shape = verification_shape(&mut rng, case);
        let elements_per_batch = shape.query_len * shape.heads * shape.head_dim;
        let key_elements_per_batch = shape.key_len * shape.heads * shape.head_dim;
        let query_key_bound = if case.is_multiple_of(11) { 12.0 } else { 3.0 };
        let query: Vec<f32> = (0..shape.batch * elements_per_batch)
            .map(|_| rng.sample_value(query_key_bound))
            .collect();
        let key: Vec<f32> = (0..shape.batch * key_elements_per_batch)
            .map(|_| rng.sample_value(query_key_bound))
            .collect();
        let value: Vec<f32> = (0..shape.batch * key_elements_per_batch)
            .map(|_| rng.sample_value(3.0))
            .collect();
        let query_lengths = (0..shape.batch)
            .map(|batch| {
                if case.is_multiple_of(9) && batch == 0 {
                    0
                } else {
                    rng.usize_inclusive(shape.query_len)
                }
            })
            .collect::<Vec<_>>();
        let key_lengths = (0..shape.batch)
            .map(|batch| {
                if case.is_multiple_of(7) && batch == 0 {
                    0
                } else {
                    rng.usize_inclusive(shape.key_len)
                }
            })
            .collect::<Vec<_>>();
        let causal = case.is_multiple_of(2);
        let query_tile = 1 + rng.next_usize(8);
        let key_tile = 1 + rng.next_usize(9);
        let input = AttentionInput {
            shape,
            query: &query,
            key: &key,
            value: &value,
            query_lengths: &query_lengths,
            key_lengths: &key_lengths,
            causal,
        };
        let tiled = tiled_attention(
            input,
            KernelConfig {
                query_tile_size: query_tile,
                key_tile_size: key_tile,
            },
        )?;
        let reference = dense_attention(input)?;

        let score_workspace_bytes = bounded_score_workspace_bytes(shape, query_tile, key_tile)?;
        let row_state_bytes = bounded_row_state_bytes(shape, query_tile)?;
        let workspace_limit = score_workspace_bytes
            .checked_add(row_state_bytes)
            .ok_or("scratch estimate overflows usize")?;
        if tiled.scratch_high_water_bytes > workspace_limit {
            return Err(format!(
                "case {case}: scratch high-water {} exceeds tile-bounded workspace {workspace_limit}",
                tiled.scratch_high_water_bytes
            )
            .into());
        }
        let dense_score_bytes = dense_score_bytes(shape)?;
        largest_dense_score_bytes = largest_dense_score_bytes.max(dense_score_bytes);
        peak_scratch = peak_scratch.max(tiled.scratch_high_water_bytes);

        for (index, (&actual, &expected)) in tiled.values.iter().zip(&reference).enumerate() {
            let absolute_error = (actual as f64 - expected).abs();
            let relative_error = absolute_error / expected.abs().max(VERIFY_ATOL);
            maximum_absolute_error = maximum_absolute_error.max(absolute_error);
            maximum_relative_error = maximum_relative_error.max(relative_error);
            if absolute_error > VERIFY_ATOL + VERIFY_RTOL * expected.abs() {
                return Err(format!(
                    "case {case}, output[{index}] differs from f64 oracle: actual={actual:.8e}, expected={expected:.8e}, abs_error={absolute_error:.3e}, rel_error={relative_error:.3e}"
                )
                .into());
            }
        }
    }

    println!("verification passed: {cases} cases, seed {seed}");
    println!("tolerances: atol={VERIFY_ATOL:.1e}, rtol={VERIFY_RTOL:.1e}");
    println!("relative error denominator: max(|oracle|, atol)");
    println!("maximum absolute error: {maximum_absolute_error:.3e}");
    println!("maximum relative error: {maximum_relative_error:.3e}");
    println!("peak scratch high-water: {peak_scratch} bytes");
    println!("largest dense f64 score matrix: {largest_dense_score_bytes} bytes");
    Ok(())
}

fn verification_shape(rng: &mut Rng, case: usize) -> AttentionShape {
    if case.is_multiple_of(4) {
        AttentionShape {
            batch: 1 + rng.next_usize(2),
            heads: 1 + rng.next_usize(3),
            query_len: 10 + rng.next_usize(12),
            key_len: 11 + rng.next_usize(12),
            head_dim: 1 + rng.next_usize(12),
        }
    } else {
        AttentionShape {
            batch: 1 + rng.next_usize(3),
            heads: 1 + rng.next_usize(4),
            query_len: rng.next_usize(25),
            key_len: rng.next_usize(25),
            head_dim: 1 + rng.next_usize(16),
        }
    }
}

fn bounded_score_workspace_bytes(
    shape: AttentionShape,
    query_tile: usize,
    key_tile: usize,
) -> Result<usize, Box<dyn Error>> {
    let rows = query_tile.min(shape.query_len.max(1));
    let columns = key_tile.min(shape.key_len.max(1));
    rows.checked_mul(columns)
        .and_then(|elements| elements.checked_mul(std::mem::size_of::<f64>()))
        .ok_or_else(|| "score workspace estimate overflows usize".into())
}

fn bounded_row_state_bytes(
    shape: AttentionShape,
    query_tile: usize,
) -> Result<usize, Box<dyn Error>> {
    let rows = query_tile.min(shape.query_len.max(1));
    rows.checked_mul(shape.head_dim)
        .and_then(|elements| elements.checked_add(rows.checked_mul(2)?))
        .and_then(|elements| elements.checked_mul(std::mem::size_of::<f64>()))
        .ok_or_else(|| "row workspace estimate overflows usize".into())
}

fn dense_score_bytes(shape: AttentionShape) -> Result<usize, Box<dyn Error>> {
    shape
        .query_len
        .checked_mul(shape.key_len)
        .and_then(|elements| elements.checked_mul(std::mem::size_of::<f64>()))
        .ok_or_else(|| "dense score estimate overflows usize".into())
}

fn benchmark(options: &[(String, String)]) -> Result<(), Box<dyn Error>> {
    reject_unknown_options(options, &["lengths", "head-dim", "tile"])?;
    let lengths = option_value(options, "lengths", "256,512,1024")?
        .split(',')
        .map(|value| parse_usize(value, "lengths"))
        .collect::<Result<Vec<_>, _>>()?;
    if lengths.is_empty() || lengths.contains(&0) {
        return Err("--lengths must contain positive comma-separated integers".into());
    }
    let head_dim = parse_usize(option_value(options, "head-dim", "64")?, "head-dim")?;
    let tile = parse_usize(option_value(options, "tile", "64")?, "tile")?;
    if head_dim == 0 || tile == 0 {
        return Err("--head-dim and --tile must be positive".into());
    }

    println!("CPU tiled attention benchmark, batch=1, heads=1, causal=false");
    println!("length | seconds | score-pairs/s | input f32 | output f32 | output f64 | scratch peak | dense score | dense total | tiled total | dense/tiled");
    for length in lengths {
        let shape = AttentionShape {
            batch: 1,
            heads: 1,
            query_len: length,
            key_len: length,
            head_dim,
        };
        let workspace_limit = bounded_score_workspace_bytes(shape, tile, tile)?
            .checked_add(bounded_row_state_bytes(shape, tile)?)
            .ok_or("scratch estimate overflows usize")?;
        let elements = length
            .checked_mul(head_dim)
            .ok_or("benchmark tensor element count overflows usize")?;
        let dense_bytes = dense_score_bytes(shape)?;
        let (input_bytes, tiled_output_bytes, tiled_io_bytes) =
            input_and_output_bytes(shape, std::mem::size_of::<f32>())?;
        let (_, dense_output_bytes, dense_io_bytes) =
            input_and_output_bytes(shape, std::mem::size_of::<f64>())?;
        let dense_peak_bytes = dense_io_bytes
            .checked_add(dense_bytes)
            .ok_or("dense peak memory estimate overflows usize")?;
        let mut rng = Rng::new(45 ^ length as u64 ^ head_dim as u64);
        let query: Vec<f32> = (0..elements).map(|_| rng.sample_value(3.0)).collect();
        let key: Vec<f32> = (0..elements).map(|_| rng.sample_value(3.0)).collect();
        let value: Vec<f32> = (0..elements).map(|_| rng.sample_value(3.0)).collect();
        let lengths = [length];
        let input = AttentionInput {
            shape,
            query: &query,
            key: &key,
            value: &value,
            query_lengths: &lengths,
            key_lengths: &lengths,
            causal: false,
        };
        let config = KernelConfig {
            query_tile_size: tile,
            key_tile_size: tile,
        };
        let runs = if length >= 1024 { 1 } else { 2 };
        let mut total_seconds = 0.0_f64;
        let mut scratch_high_water = 0_usize;
        for _ in 0..runs {
            let start = Instant::now();
            let output = tiled_attention(input, config)?;
            total_seconds += start.elapsed().as_secs_f64();
            scratch_high_water = scratch_high_water.max(output.scratch_high_water_bytes);
            if output.values.len() != elements {
                return Err("kernel returned an unexpected output size".into());
            }
        }
        if scratch_high_water > workspace_limit {
            return Err(format!(
                "length {length}: scratch high-water {scratch_high_water} exceeds tile-bounded workspace {workspace_limit}"
            )
            .into());
        }
        let seconds = total_seconds / runs as f64;
        let tiled_peak_bytes = tiled_io_bytes
            .checked_add(scratch_high_water)
            .ok_or("tiled peak memory estimate overflows usize")?;
        let ratio = if tiled_peak_bytes == 0 {
            f64::INFINITY
        } else {
            dense_peak_bytes as f64 / tiled_peak_bytes as f64
        };
        let score_pairs_per_second = (length as f64 * length as f64) / seconds;
        println!(
            "{length:>6} | {seconds:>7.4} | {score_pairs_per_second:>13.3e} | {input_bytes:>9} | {tiled_output_bytes:>10} | {dense_output_bytes:>10} | {scratch_high_water:>11} | {dense_bytes:>10} | {dense_peak_bytes:>10} | {tiled_peak_bytes:>11} | {ratio:>9.2}x"
        );
    }
    println!("input is f32 Q/K/V storage; output columns show f32 tiled and f64 dense storage");
    println!("dense peak adds f64 output and one f64 query-by-key score matrix to f32 inputs");
    println!("tiled peak adds measured temporary workspace to f32 inputs and output");
    Ok(())
}

fn input_and_output_bytes(
    shape: AttentionShape,
    output_element_bytes: usize,
) -> Result<(usize, usize, usize), Box<dyn Error>> {
    let input_sequences = shape
        .query_len
        .checked_add(
            shape
                .key_len
                .checked_mul(2)
                .ok_or("input size estimate overflows usize")?,
        )
        .ok_or("input size estimate overflows usize")?;
    let input_elements = shape
        .batch
        .checked_mul(shape.heads)
        .and_then(|count| count.checked_mul(shape.head_dim))
        .and_then(|features| features.checked_mul(input_sequences))
        .ok_or("input size estimate overflows usize")?;
    let input_bytes = input_elements
        .checked_mul(std::mem::size_of::<f32>())
        .ok_or("input byte estimate overflows usize")?;
    let output_elements = shape
        .batch
        .checked_mul(shape.heads)
        .and_then(|count| count.checked_mul(shape.query_len))
        .and_then(|rows| rows.checked_mul(shape.head_dim))
        .ok_or("output size estimate overflows usize")?;
    let output_bytes = output_elements
        .checked_mul(output_element_bytes)
        .ok_or("output byte estimate overflows usize")?;
    let total_bytes = input_bytes
        .checked_add(output_bytes)
        .ok_or("input/output byte estimate overflows usize")?;
    Ok((input_bytes, output_bytes, total_bytes))
}

struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9e37_79b9_7f4a_7c15),
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn next_usize(&mut self, upper_exclusive: usize) -> usize {
        if upper_exclusive == 0 {
            0
        } else {
            (self.next_u64() % upper_exclusive as u64) as usize
        }
    }

    fn usize_inclusive(&mut self, maximum: usize) -> usize {
        self.next_usize(maximum.saturating_add(1))
    }

    fn sample_value(&mut self, bound: f32) -> f32 {
        let unit = (self.next_u64() >> 40) as f32 / ((1_u32 << 24) as f32);
        (unit * 2.0 - 1.0) * bound
    }
}
