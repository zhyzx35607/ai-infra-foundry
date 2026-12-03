use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::fmt::Display;
use std::process;

use dremel_nested_column_kernel::assembler::{NestedColumnAssembler, DEF_VALUE};
use dremel_nested_column_kernel::levels::{decode_hybrid, encode_hybrid};
use dremel_nested_column_kernel::verify;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut arguments = env::args().skip(1);
    let Some(command) = arguments.next() else {
        print_usage();
        return Err("a command is required".into());
    };
    let options = parse_options(arguments.collect())?;

    match command.as_str() {
        "verify" => run_verify(&options),
        "inspect" => run_inspect(&options),
        "encode" => run_encode(&options),
        "reconstruct" => run_reconstruct(&options),
        "help" | "--help" | "-h" => {
            print_usage();
            Ok(())
        }
        _ => {
            print_usage();
            Err(format!("unknown command {command:?}").into())
        }
    }
}

fn run_verify(options: &BTreeMap<String, String>) -> Result<(), Box<dyn Error>> {
    validate_options(options, &["seed", "rows", "page-sizes"])?;
    let seed = option_parse(options, "seed", 1_u64)?;
    let rows = option_parse(options, "rows", 1_000_usize)?;
    let page_sizes = options
        .get("page-sizes")
        .map(|value| parse_list::<usize>(value, "page-sizes"))
        .transpose()?
        .unwrap_or_else(|| vec![1, 7, 128, 4096]);
    let report = verify::verify(seed, rows, &page_sizes)?;
    println!(
        "verified seed={} rows={} level-events={} page-sizes={:?} malformed-levels=rejected",
        report.seed, report.rows, report.events, report.page_sizes
    );
    Ok(())
}

fn run_inspect(options: &BTreeMap<String, String>) -> Result<(), Box<dyn Error>> {
    validate_options(options, &["bit-width", "count", "data"])?;
    let bit_width = required_parse(options, "bit-width")?;
    let value_count = required_parse(options, "count")?;
    let bytes = parse_hex(required(options, "data")?)?;
    let decoded = decode_hybrid(&bytes, bit_width, value_count)?;
    println!("bit-width={bit_width} value-count={value_count}");
    println!("levels={decoded:?}");
    Ok(())
}

fn run_encode(options: &BTreeMap<String, String>) -> Result<(), Box<dyn Error>> {
    validate_options(options, &["bit-width", "values"])?;
    let bit_width = required_parse(options, "bit-width")?;
    let values: Vec<u32> = parse_list(required(options, "values")?, "values")?;
    let bytes = encode_hybrid(&values, bit_width)?;
    println!("bit-width={bit_width} value-count={}", values.len());
    println!("data={}", format_hex(&bytes));
    Ok(())
}

fn run_reconstruct(options: &BTreeMap<String, String>) -> Result<(), Box<dyn Error>> {
    validate_options(
        options,
        &["repetitions", "definitions", "values", "page-size"],
    )?;
    let repetitions: Vec<u32> = parse_list(required(options, "repetitions")?, "repetitions")?;
    let definitions: Vec<u32> = parse_list(required(options, "definitions")?, "definitions")?;
    let values: Vec<i64> = parse_list(required(options, "values")?, "values")?;
    if repetitions.len() != definitions.len() {
        return Err(format!(
            "repetition and definition lengths differ ({} vs {})",
            repetitions.len(),
            definitions.len()
        )
        .into());
    }
    let default_page_size = repetitions.len().max(1);
    let page_size = option_parse(options, "page-size", default_page_size)?;
    if page_size == 0 {
        return Err("page-size must be positive".into());
    }

    let mut assembler = NestedColumnAssembler::new();
    let mut level_start = 0usize;
    let mut value_start = 0usize;
    while level_start < repetitions.len() {
        let level_end = repetitions.len().min(level_start.saturating_add(page_size));
        let page_value_count = definitions
            .get(level_start..level_end)
            .ok_or("repetition and definition lengths differ")?
            .iter()
            .filter(|&&definition| definition == DEF_VALUE)
            .count();
        let value_end = value_start
            .checked_add(page_value_count)
            .ok_or("physical value index overflow")?;
        let page_values = values
            .get(value_start..value_end)
            .ok_or("physical values do not cover the present elements")?;
        assembler.push_page(
            &repetitions[level_start..level_end],
            &definitions[level_start..level_end],
            page_values,
        )?;
        level_start = level_end;
        value_start = value_end;
    }
    if value_start != values.len() {
        return Err(format!(
            "{} unused physical value(s) remain",
            values.len() - value_start
        )
        .into());
    }

    let column = assembler.finish()?;
    let rows = column.logical_rows()?;
    println!("offsets={:?}", column.offsets);
    println!("list-validity={:?}", column.list_validity);
    println!("element-validity={:?}", column.element_validity);
    println!("values={:?}", column.values);
    println!("rows={rows:?}");
    Ok(())
}

fn parse_options(arguments: Vec<String>) -> Result<BTreeMap<String, String>, Box<dyn Error>> {
    let mut options = BTreeMap::new();
    let mut arguments = arguments.into_iter();
    while let Some(flag) = arguments.next() {
        let Some(name) = flag.strip_prefix("--") else {
            return Err(format!("expected an option beginning with --, got {flag:?}").into());
        };
        let value = arguments
            .next()
            .ok_or_else(|| format!("missing value for --{name}"))?;
        if options.insert(name.to_owned(), value).is_some() {
            return Err(format!("option --{name} was supplied more than once").into());
        }
    }
    Ok(options)
}

fn validate_options(options: &BTreeMap<String, String>, allowed: &[&str]) -> Result<(), String> {
    if let Some(name) = options
        .keys()
        .find(|name| !allowed.contains(&name.as_str()))
    {
        return Err(format!("unknown option --{name}"));
    }
    Ok(())
}

fn required<'a>(options: &'a BTreeMap<String, String>, name: &str) -> Result<&'a str, String> {
    options
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| format!("missing required option --{name}"))
}

fn required_parse<T>(options: &BTreeMap<String, String>, name: &str) -> Result<T, Box<dyn Error>>
where
    T: std::str::FromStr,
    T::Err: Display + 'static,
{
    required(options, name)?
        .parse::<T>()
        .map_err(|error| format!("invalid --{name}: {error}").into())
}

fn option_parse<T>(
    options: &BTreeMap<String, String>,
    name: &str,
    default: T,
) -> Result<T, Box<dyn Error>>
where
    T: std::str::FromStr,
    T::Err: Display + 'static,
{
    match options.get(name) {
        Some(value) => value
            .parse::<T>()
            .map_err(|error| format!("invalid --{name}: {error}").into()),
        None => Ok(default),
    }
}

fn parse_list<T>(input: &str, name: &str) -> Result<Vec<T>, Box<dyn Error>>
where
    T: std::str::FromStr,
    T::Err: Display + 'static,
{
    if input.is_empty() {
        return Ok(Vec::new());
    }
    input
        .split(',')
        .enumerate()
        .map(|(index, item)| {
            item.parse::<T>().map_err(|error| {
                format!("invalid {name} item {} ({item:?}): {error}", index + 1).into()
            })
        })
        .collect()
}

fn parse_hex(input: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    let input = input.strip_prefix("0x").unwrap_or(input);
    let digits: String = input
        .chars()
        .filter(|character| !character.is_ascii_whitespace())
        .collect();
    if digits.len() & 1 != 0 {
        return Err("hex data must contain an even number of digits".into());
    }
    digits
        .as_bytes()
        .chunks(2)
        .enumerate()
        .map(|(index, pair)| {
            let high =
                hex_digit(pair[0]).ok_or_else(|| format!("invalid hex byte at index {index}"))?;
            let low =
                hex_digit(pair[1]).ok_or_else(|| format!("invalid hex byte at index {index}"))?;
            Ok((high << 4) | low)
        })
        .collect::<Result<Vec<_>, String>>()
        .map_err(Into::into)
}

fn hex_digit(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

fn format_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len().saturating_mul(2));
    for &byte in bytes {
        encoded.push(char::from(DIGITS[usize::from(byte >> 4)]));
        encoded.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    encoded
}

fn print_usage() {
    eprintln!(
        "Usage:\n  dremel-nested-column-kernel verify [--seed N] [--rows N] [--page-sizes N,N,...]\n  dremel-nested-column-kernel encode --bit-width N --values U32,U32,...\n  dremel-nested-column-kernel inspect --bit-width N --count N --data HEX\n  dremel-nested-column-kernel reconstruct --repetitions U32,... --definitions U32,... --values I64,... [--page-size N]"
    );
}
