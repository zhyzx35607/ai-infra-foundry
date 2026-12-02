use std::env;
use std::process::ExitCode;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Algorithm {
    Sequential,
    Tree,
    Block,
}

impl Algorithm {
    fn name(self) -> &'static str {
        match self {
            Self::Sequential => "sequential",
            Self::Tree => "tree",
            Self::Block => "block",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Overflow {
    Error,
    Wrapping,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Inclusive,
    Exclusive,
}

#[derive(Debug)]
struct Config {
    sizes: Vec<usize>,
    seed: u64,
    algorithm: Option<Algorithm>,
    block_size: usize,
    overflow: Overflow,
    mode: Mode,
}

struct Report {
    size: usize,
    seed: u64,
    algorithm: &'static str,
    mode: &'static str,
    overflow: &'static str,
    block_size: usize,
    operation_count: u64,
    synchronization_depth: u32,
    temporary_storage_elements: usize,
    estimated_bytes_moved: u64,
    checksum: u64,
    output: Vec<i64>,
}

impl Report {
    fn to_json(&self) -> String {
        let output = self
            .output
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"size\":{},\"seed\":{},\"algorithm\":\"{}\",\"mode\":\"{}\",\"overflow\":\"{}\",\"block_size\":{},\"operation_count\":{},\"synchronization_depth\":{},\"temporary_storage_elements\":{},\"estimated_bytes_moved\":{},\"checksum\":{},\"output\":[{}]}}",
            self.size, self.seed, self.algorithm, self.mode, self.overflow, self.block_size,
            self.operation_count, self.synchronization_depth, self.temporary_storage_elements,
            self.estimated_bytes_moved, self.checksum, output
        )
    }
}

fn usage() -> &'static str {
    "Usage: prefix-scan-lab [--sizes N[,N...]] [--seed U64] [--algorithm all|sequential|tree|block] [--block-size N] [--mode inclusive|exclusive] [--overflow error|wrapping]\n"
}

fn parse_args(args: &[String]) -> Result<Config, String> {
    let mut config = Config {
        sizes: vec![16, 1024, 65536],
        seed: 1,
        algorithm: None,
        block_size: 256,
        overflow: Overflow::Error,
        mode: Mode::Inclusive,
    };
    let mut index = 1;
    while index < args.len() {
        let flag = args[index].as_str();
        index += 1;
        if flag == "--help" || flag == "-h" {
            return Err(usage().to_string());
        }
        let value = args
            .get(index)
            .ok_or_else(|| format!("missing value for {flag}\n{}", usage()))?;
        index += 1;
        match flag {
            "--sizes" => {
                config.sizes = value
                    .split(',')
                    .map(|part| {
                        part.parse::<usize>()
                            .map_err(|_| format!("invalid size: {part}"))
                    })
                    .collect::<Result<_, _>>()?;
                if config.sizes.is_empty() {
                    return Err("at least one size is required".into());
                }
            }
            "--seed" => {
                config.seed = value
                    .parse()
                    .map_err(|_| "seed must be an unsigned 64-bit integer".to_string())?
            }
            "--algorithm" => {
                config.algorithm = match value.as_str() {
                    "all" => None,
                    "sequential" => Some(Algorithm::Sequential),
                    "tree" => Some(Algorithm::Tree),
                    "block" => Some(Algorithm::Block),
                    _ => return Err(format!("unknown algorithm: {value}")),
                }
            }
            "--block-size" => {
                config.block_size = value
                    .parse()
                    .map_err(|_| "block size must be a positive integer".to_string())?;
                if config.block_size == 0 {
                    return Err("block size must be positive".into());
                }
            }
            "--mode" => {
                config.mode = match value.as_str() {
                    "inclusive" => Mode::Inclusive,
                    "exclusive" => Mode::Exclusive,
                    _ => return Err(format!("unknown scan mode: {value}")),
                }
            }
            "--overflow" => {
                config.overflow = match value.as_str() {
                    "error" => Overflow::Error,
                    "wrapping" => Overflow::Wrapping,
                    _ => return Err(format!("unknown overflow policy: {value}")),
                }
            }
            _ => return Err(format!("unknown argument: {flag}\n{}", usage())),
        }
    }
    Ok(config)
}

fn add(a: i64, b: i64, overflow: Overflow) -> Result<i64, String> {
    match overflow {
        Overflow::Error => a
            .checked_add(b)
            .ok_or_else(|| "i64 addition overflow".into()),
        Overflow::Wrapping => Ok(a.wrapping_add(b)),
    }
}

fn sequential(input: &[i64], mode: Mode, overflow: Overflow) -> Result<Vec<i64>, String> {
    let mut output = Vec::with_capacity(input.len());
    let mut accumulator = 0_i64;
    for &value in input {
        if mode == Mode::Inclusive {
            accumulator = add(accumulator, value, overflow)?;
            output.push(accumulator);
        } else {
            output.push(accumulator);
            accumulator = add(accumulator, value, overflow)?;
        }
    }
    Ok(output)
}

fn tree_scan(values: &[i64], overflow: Overflow) -> Result<(Vec<i64>, u64, u32), String> {
    let n = values.len();
    if n == 0 {
        return Ok((Vec::new(), 0, 0));
    }
    let width = n
        .checked_next_power_of_two()
        .ok_or_else(|| "input too large for tree scan".to_string())?;
    let mut tree = vec![0_i64; width];
    tree[..n].copy_from_slice(values);
    let mut operations = 0_u64;
    let mut depth = 0_u32;
    let mut stride = 1;
    while stride < width {
        for right in ((stride * 2 - 1)..width).step_by(stride * 2) {
            tree[right] = add(tree[right - stride], tree[right], overflow)?;
            operations += 1;
        }
        depth += 1;
        stride *= 2;
    }
    tree[width - 1] = 0;
    stride = width / 2;
    while stride > 0 {
        for right in ((stride * 2 - 1)..width).step_by(stride * 2) {
            let left = right - stride;
            let saved = tree[left];
            tree[left] = tree[right];
            tree[right] = add(tree[right], saved, overflow)?;
            operations += 1;
        }
        depth += 1;
        stride /= 2;
    }
    tree.truncate(n);
    Ok((tree, operations, depth))
}

fn block_scan(
    input: &[i64],
    mode: Mode,
    overflow: Overflow,
    block_size: usize,
) -> Result<(Vec<i64>, u64, u32, usize), String> {
    if input.is_empty() {
        return Ok((Vec::new(), 0, 0, 0));
    }
    let mut output = vec![0_i64; input.len()];
    let mut totals = Vec::with_capacity(input.len().div_ceil(block_size));
    let mut operations = 0_u64;
    let mut depth = 0_u32;
    for (block_index, chunk) in input.chunks(block_size).enumerate() {
        let (local, ops, local_depth) = tree_scan(chunk, overflow)?;
        operations += ops;
        depth = depth.max(local_depth);
        let start = block_index * block_size;
        let total = add(local[chunk.len() - 1], chunk[chunk.len() - 1], overflow)?;
        operations += 1;
        totals.push(total);
        output[start..start + chunk.len()].copy_from_slice(&local);
    }
    let (offsets, offset_ops, offset_depth) = tree_scan(&totals, overflow)?;
    operations += offset_ops;
    depth += offset_depth;
    if totals.len() > 1 {
        depth += 1;
    }
    for (block_index, chunk) in input.chunks(block_size).enumerate().skip(1) {
        let offset = add(offsets[block_index - 1], totals[block_index - 1], overflow)?;
        operations += 1;
        let start = block_index * block_size;
        for (output_value, _) in output[start..start + chunk.len()].iter_mut().zip(chunk) {
            *output_value = add(*output_value, offset, overflow)?;
            operations += 1;
        }
    }
    if mode == Mode::Inclusive {
        for (value, &input_value) in output.iter_mut().zip(input) {
            *value = add(*value, input_value, overflow)?;
            operations += 1;
        }
    }
    Ok((output, operations, depth, totals.len()))
}

fn generate(size: usize, seed: u64) -> Vec<i64> {
    let mut state = seed;
    (0..size)
        .map(|_| {
            state = state.wrapping_add(0x9e3779b97f4a7c15);
            let mut value = state;
            value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
            ((value ^ (value >> 31)) % 2001) as i64 - 1000
        })
        .collect()
}

fn checksum(values: &[i64]) -> u64 {
    values.iter().fold(0xcbf29ce484222325_u64, |hash, value| {
        (hash ^ (*value as u64)).wrapping_mul(0x100000001b3)
    })
}

fn run(config: Config) -> Result<(), String> {
    let algorithms = config.algorithm.map_or_else(
        || vec![Algorithm::Sequential, Algorithm::Tree, Algorithm::Block],
        |algorithm| vec![algorithm],
    );
    let mode_name = if config.mode == Mode::Inclusive {
        "inclusive"
    } else {
        "exclusive"
    };
    let overflow_name = if config.overflow == Overflow::Error {
        "error"
    } else {
        "wrapping"
    };
    for size in config.sizes {
        let input = generate(size, config.seed);
        for &algorithm in &algorithms {
            let (output, operations, depth, temporary) = match algorithm {
                Algorithm::Sequential => (
                    sequential(&input, config.mode, config.overflow)?,
                    size.saturating_sub(1) as u64,
                    size.saturating_sub(1) as u32,
                    0,
                ),
                Algorithm::Tree => {
                    let (mut result, operations, depth) = tree_scan(&input, config.overflow)?;
                    if config.mode == Mode::Inclusive {
                        for (value, &input_value) in result.iter_mut().zip(&input) {
                            *value = add(*value, input_value, config.overflow)?;
                        }
                    }
                    let temp = size.checked_next_power_of_two().unwrap_or(size);
                    (result, operations, depth, temp)
                }
                Algorithm::Block => {
                    block_scan(&input, config.mode, config.overflow, config.block_size)?
                }
            };
            let bytes_per_element = 8_u64;
            let bytes = match algorithm {
                Algorithm::Sequential => (size as u64)
                    .saturating_mul(2)
                    .saturating_mul(bytes_per_element),
                Algorithm::Tree => (size as u64)
                    .saturating_mul(4)
                    .saturating_mul(bytes_per_element),
                Algorithm::Block => (size as u64)
                    .saturating_mul(6)
                    .saturating_add((temporary as u64).saturating_mul(2))
                    .saturating_mul(bytes_per_element),
            };
            let report = Report {
                size,
                seed: config.seed,
                algorithm: algorithm.name(),
                mode: mode_name,
                overflow: overflow_name,
                block_size: config.block_size,
                operation_count: operations,
                synchronization_depth: depth,
                temporary_storage_elements: temporary,
                estimated_bytes_moved: bytes,
                checksum: checksum(&output),
                output,
            };
            println!("{}", report.to_json());
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match parse_args(&env::args().collect::<Vec<_>>()).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn implementations_match_reference_on_edge_and_large_inputs() {
        let cases = [
            Vec::new(),
            vec![7],
            vec![4, -9, 3, 1, -2, 8, 6],
            (0..100_003).map(|value| (value % 31) as i64 - 15).collect(),
        ];
        for input in cases {
            for mode in [Mode::Inclusive, Mode::Exclusive] {
                let expected = sequential(&input, mode, Overflow::Error).unwrap();
                let (tree, _, _, _) = if input.is_empty() {
                    (Vec::new(), 0, 0, 0)
                } else {
                    let (mut values, ops, depth) = tree_scan(&input, Overflow::Error).unwrap();
                    if mode == Mode::Inclusive {
                        for (value, &item) in values.iter_mut().zip(&input) {
                            *value += item;
                        }
                    }
                    (values, ops, depth, 0)
                };
                assert_eq!(tree, expected);
                let (block, _, _, _) = block_scan(&input, mode, Overflow::Error, 17).unwrap();
                assert_eq!(block, expected);
            }
        }
    }

    #[test]
    fn overflow_policy_is_explicit() {
        let input = [i64::MAX, 1];
        assert!(sequential(&input, Mode::Inclusive, Overflow::Error).is_err());
        assert!(tree_scan(&input, Overflow::Error).is_err());
        assert!(block_scan(&input, Mode::Inclusive, Overflow::Error, 1).is_err());
        let expected = vec![i64::MAX, i64::MIN];
        assert_eq!(
            sequential(&input, Mode::Inclusive, Overflow::Wrapping).unwrap(),
            expected
        );
        let (mut tree, _, _) = tree_scan(&input, Overflow::Wrapping).unwrap();
        for (value, &item) in tree.iter_mut().zip(&input) {
            *value = value.wrapping_add(item);
        }
        assert_eq!(tree, expected);
        assert_eq!(
            block_scan(&input, Mode::Inclusive, Overflow::Wrapping, 1)
                .unwrap()
                .0,
            expected
        );
    }

    #[test]
    fn model_reports_expected_tree_work_and_repeatable_checksums() {
        let args = vec![
            "lab".into(),
            "--sizes".into(),
            "0,1,17".into(),
            "--seed".into(),
            "42".into(),
        ];
        let config = parse_args(&args).unwrap();
        assert_eq!(config.sizes, vec![0, 1, 17]);
        let values = generate(1000, 42);
        assert_eq!(checksum(&values), checksum(&generate(1000, 42)));
        let (_, work, depth) = tree_scan(&[1; 17], Overflow::Error).unwrap();
        assert_eq!(work, 62);
        assert_eq!(depth, 10);
    }
}
