use parquet_hybrid_codec::{
    decode_dictionary_indices, decode_levels, decode_raw, encode_dictionary_indices, encode_levels,
    encode_raw,
};
use serde_json::Value;
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::time::Instant;

const DEFAULT_MAX_VALUES: usize = 1_000_000;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        print_help();
        return Err("expected encode, decode, or verify".into());
    };

    match command.as_str() {
        "encode" => encode_command(args.collect()),
        "decode" => decode_command(args.collect()),
        "verify" => verify_command(args.collect()),
        "help" | "--help" | "-h" => {
            print_help();
            Ok(())
        }
        other => Err(format!("unknown command `{other}` (try --help)")),
    }
}

#[derive(Default)]
struct Options {
    framing: Option<String>,
    bit_width: Option<u8>,
    expected: Option<usize>,
    max_values: Option<usize>,
    input_format: Option<String>,
    output_format: Option<String>,
    data: Option<String>,
}

fn parse_options(args: Vec<String>) -> Result<Options, String> {
    let mut options = Options::default();
    let mut index = 0;
    while index < args.len() {
        let key = args[index].as_str();
        if key == "--help" || key == "-h" {
            print_help();
            std::process::exit(0);
        }
        let value = args
            .get(index + 1)
            .ok_or_else(|| format!("{key} requires a value"))?;
        match key {
            "--framing" | "--format" => options.framing = Some(value.clone()),
            "--bit-width" => {
                let width: u8 = value
                    .parse()
                    .map_err(|_| format!("invalid bit width `{value}`"))?;
                if width > 32 {
                    return Err(format!("bit width must be from 0 through 32, got {width}"));
                }
                options.bit_width = Some(width);
            }
            "--expected" | "--expected-count" => {
                options.expected = Some(parse_usize(value, "expected value count")?)
            }
            "--max-values" => options.max_values = Some(parse_usize(value, "maximum value count")?),
            "--input-format" | "--input" => options.input_format = Some(value.clone()),
            "--output-format" | "--output" => options.output_format = Some(value.clone()),
            "--data" | "--values" => options.data = Some(value.clone()),
            _ => return Err(format!("unknown option `{key}`")),
        }
        index += 2;
    }
    Ok(options)
}

fn encode_command(args: Vec<String>) -> Result<(), String> {
    let options = parse_options(args)?;
    let framing = options.framing.as_deref().unwrap_or("raw");
    let width = options
        .bit_width
        .ok_or_else(|| "encode requires --bit-width".to_string())?;
    if width > 32 {
        return Err("bit width must be from 0 through 32".into());
    }
    let values = read_values(options.data)?;
    if let Some(expected) = options.expected {
        if values.len() != expected {
            return Err(format!(
                "expected {expected} input values, received {}",
                values.len()
            ));
        }
    }

    let bytes = match framing {
        "raw" => encode_raw(&values, width),
        "levels" => encode_levels(&values, width),
        "dictionary" => encode_dictionary_indices(&values, width),
        other => {
            return Err(format!(
                "unknown framing `{other}` (use raw, levels, dictionary)"
            ))
        }
    }
    .map_err(|error| error.to_string())?;

    match options.output_format.as_deref().unwrap_or("hex") {
        "hex" => println!("{}", to_hex(&bytes)),
        "binary" => io::stdout()
            .write_all(&bytes)
            .map_err(|error| format!("writing binary output: {error}"))?,
        other => {
            return Err(format!(
                "unknown output format `{other}` (use hex or binary)"
            ))
        }
    }
    Ok(())
}

fn decode_command(args: Vec<String>) -> Result<(), String> {
    let options = parse_options(args)?;
    let framing = options.framing.as_deref().unwrap_or("raw");
    let max_values = options.max_values.unwrap_or(DEFAULT_MAX_VALUES);
    if max_values == 0 {
        return Err("--max-values must be greater than zero".into());
    }
    let input_format = options.input_format.as_deref().unwrap_or("hex");
    let bytes = read_bytes(options.data, input_format)?;

    let (values, consumed, inferred_width) = match framing {
        "raw" | "levels" => {
            let width = options
                .bit_width
                .ok_or_else(|| format!("{framing} decoding requires --bit-width"))?;
            if width > 32 {
                return Err("bit width must be from 0 through 32".into());
            }
            let decoded = if framing == "raw" {
                decode_raw(&bytes, width, options.expected, max_values)
            } else {
                decode_levels(&bytes, width, options.expected, max_values)
            }
            .map_err(|error| error.to_string())?;
            (decoded.values, decoded.consumed, Some(width))
        }
        "dictionary" => {
            if options.bit_width.is_some() {
                return Err("dictionary streams carry their bit width; omit --bit-width".into());
            }
            let decoded = decode_dictionary_indices(&bytes, options.expected, max_values)
                .map_err(|error| error.to_string())?;
            (decoded.values, decoded.consumed, Some(decoded.bit_width))
        }
        other => {
            return Err(format!(
                "unknown framing `{other}` (use raw, levels, dictionary)"
            ))
        }
    };

    if options.output_format.as_deref().unwrap_or("values") != "values" {
        return Err(
            "decode output format is `values`; encoded bytes are available with encode".into(),
        );
    }
    println!("values: {}", join_values(&values));
    if let Some(width) = inferred_width {
        println!("bit_width: {width}");
    }
    println!("consumed_bytes: {consumed}");
    if consumed < bytes.len() {
        println!("remaining_bytes_hex: {}", to_hex(&bytes[consumed..]));
    }
    Ok(())
}

fn verify_command(args: Vec<String>) -> Result<(), String> {
    let mut seed = 1811u64;
    let mut cases = 10_000usize;
    let mut interop = None::<PathBuf>;
    let mut index = 0;
    while index < args.len() {
        let key = args[index].as_str();
        let value = args
            .get(index + 1)
            .ok_or_else(|| format!("{key} requires a value"))?;
        match key {
            "--seed" => {
                seed = value
                    .parse()
                    .map_err(|_| format!("invalid seed `{value}`"))?;
            }
            "--cases" => cases = parse_usize(value, "case count")?,
            "--interop" => interop = Some(PathBuf::from(value)),
            "--help" | "-h" => {
                print_help();
                return Ok(());
            }
            _ => return Err(format!("unknown verify option `{key}`")),
        }
        index += 2;
    }
    let interop = interop.ok_or_else(|| "verify requires --interop PATH".to_string())?;
    if cases == 0 {
        return Err("--cases must be greater than zero".into());
    }

    let vector_count = verify_interop(&interop)?;
    let roundtrips = verify_roundtrips(seed, cases)?;
    let malformed = verify_malformed_rejection()?;
    let (repetitive_rate, repetitive_bytes) = benchmark(seed, true)?;
    let (random_rate, random_bytes) = benchmark(seed, false)?;

    println!("round trips: {roundtrips} passed");
    println!(
        "interoperability vectors: {vector_count} passed ({})",
        interop.display()
    );
    println!("malformed runs: {malformed} rejected within configured bounds");
    println!(
        "throughput repetitive: {:.0} values/s, {} encoded bytes",
        repetitive_rate, repetitive_bytes
    );
    println!(
        "throughput random: {:.0} values/s, {} encoded bytes",
        random_rate, random_bytes
    );
    Ok(())
}

fn verify_interop(path: &PathBuf) -> Result<usize, String> {
    let content = fs::read_to_string(path).map_err(|error| {
        format!(
            "reading interoperability fixture {}: {error}",
            path.display()
        )
    })?;
    let root: Value = serde_json::from_str(&content).map_err(|error| {
        format!(
            "parsing interoperability fixture {}: {error}",
            path.display()
        )
    })?;
    let vectors = root
        .get("vectors")
        .and_then(Value::as_array)
        .ok_or_else(|| "interop JSON must contain a `vectors` array".to_string())?;
    if vectors.is_empty() {
        return Err("interop fixture must contain at least one vector".into());
    }
    for (index, vector) in vectors.iter().enumerate() {
        let label = vector
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("vector-{index}"));
        let width = json_usize(vector.get("bit_width"), &label, "bit_width")?;
        if width > 32 {
            return Err(format!("{label}: bit_width must be 0 through 32"));
        }
        let values = vector
            .get("values")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{label}: values must be an array"))?
            .iter()
            .map(|value| {
                value
                    .as_u64()
                    .and_then(|value| u32::try_from(value).ok())
                    .ok_or_else(|| format!("{label}: values must be unsigned 32-bit integers"))
            })
            .collect::<Result<Vec<_>, _>>()?;

        let format = vector
            .get("format")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{label}: format must be raw, levels, or dictionary"))?;
        let expected_hex = vector
            .get("encoded_hex")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{label}: encoded_hex must be a string"))?;
        let expected = parse_hex(expected_hex)?;
        let encoded = match format {
            "raw" => encode_raw(&values, width as u8),
            "levels" => encode_levels(&values, width as u8),
            "dictionary" => encode_dictionary_indices(&values, width as u8),
            other => return Err(format!("{label}: unsupported format `{other}`")),
        }
        .map_err(|error| format!("{label}: encoding failed: {error}"))?;
        if encoded != expected {
            return Err(format!(
                "{label}: {format} encoding mismatch (expected {}, produced {})",
                to_hex(&expected),
                to_hex(&encoded)
            ));
        }
        let (decoded_values, consumed, decoded_width) = match format {
            "raw" => {
                let decoded = decode_raw(
                    &expected,
                    width as u8,
                    Some(values.len()),
                    values.len().max(1),
                )
                .map_err(|error| format!("{label}: raw vector failed to decode: {error}"))?;
                (decoded.values, decoded.consumed, width as u8)
            }
            "levels" => {
                let decoded = decode_levels(
                    &expected,
                    width as u8,
                    Some(values.len()),
                    values.len().max(1),
                )
                .map_err(|error| format!("{label}: levels vector failed to decode: {error}"))?;
                (decoded.values, decoded.consumed, width as u8)
            }
            "dictionary" => {
                let decoded =
                    decode_dictionary_indices(&expected, Some(values.len()), values.len().max(1))
                        .map_err(|error| {
                        format!("{label}: dictionary vector failed to decode: {error}")
                    })?;
                (decoded.values, decoded.consumed, decoded.bit_width)
            }
            _ => unreachable!("format checked above"),
        };
        if decoded_values != values || consumed != expected.len() || decoded_width != width as u8 {
            return Err(format!(
                "{label}: {format} vector decoded to unexpected values, width, or length"
            ));
        }
    }
    Ok(vectors.len())
}

fn verify_roundtrips(seed: u64, cases: usize) -> Result<usize, String> {
    let mut random = XorShift64::new(seed);
    for case in 0..cases {
        let width = (random.next() % 33) as u8;
        let count = (random.next() % 258) as usize;
        let values = (0..count)
            .map(|_| random.next() as u32 & width_mask(width))
            .collect::<Vec<_>>();
        let max_values = count.max(1);

        let raw = encode_raw(&values, width).map_err(|error| error.to_string())?;
        let decoded = decode_raw(&raw, width, Some(count), max_values)
            .map_err(|error| format!("case {case}: raw decode: {error}"))?;
        if decoded.values != values || decoded.consumed != raw.len() {
            return Err(format!("case {case}: raw round trip mismatch"));
        }

        let levels = encode_levels(&values, width).map_err(|error| error.to_string())?;
        let decoded = decode_levels(&levels, width, Some(count), max_values)
            .map_err(|error| format!("case {case}: levels decode: {error}"))?;
        if decoded.values != values || decoded.consumed != levels.len() {
            return Err(format!("case {case}: levels round trip mismatch"));
        }

        let dictionary =
            encode_dictionary_indices(&values, width).map_err(|error| error.to_string())?;
        let decoded = decode_dictionary_indices(&dictionary, Some(count), max_values)
            .map_err(|error| format!("case {case}: dictionary decode: {error}"))?;
        if decoded.values != values
            || decoded.consumed != dictionary.len()
            || decoded.bit_width != width
        {
            return Err(format!("case {case}: dictionary round trip mismatch"));
        }
    }
    Ok(cases * 3)
}

fn verify_malformed_rejection() -> Result<usize, String> {
    // The first two payloads truncate their run data; the third advertises an
    // enormous repeated run. All are exercised with a small output cap.
    let malformed = [
        (vec![0x02], 8),
        (vec![0x03], 32),
        (
            vec![
                0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01, 0x00,
            ],
            8,
        ),
        (vec![0x00], 0),
    ];
    for (index, (payload, width)) in malformed.iter().enumerate() {
        if decode_raw(payload, *width, None, 16).is_ok() {
            return Err(format!("malformed payload {index} was accepted"));
        }
    }
    Ok(malformed.len())
}

fn benchmark(seed: u64, repetitive: bool) -> Result<(f64, usize), String> {
    const COUNT: usize = 250_000;
    let values = if repetitive {
        vec![0x5a5a_5a5a; COUNT]
    } else {
        let mut random = XorShift64::new(seed ^ 0xa5a5_9e37_79b9_7f4a);
        (0..COUNT).map(|_| random.next() as u32).collect()
    };
    let started = Instant::now();
    let encoded = encode_raw(&values, 32).map_err(|error| error.to_string())?;
    let decoded = decode_raw(&encoded, 32, Some(COUNT), COUNT)
        .map_err(|error| format!("benchmark decode: {error}"))?;
    let elapsed = started.elapsed().as_secs_f64().max(f64::MIN_POSITIVE);
    if decoded.values != values {
        return Err("benchmark round trip mismatch".into());
    }
    Ok((COUNT as f64 / elapsed, encoded.len()))
}

fn read_values(data: Option<String>) -> Result<Vec<u32>, String> {
    let text = match data {
        Some(data) => data,
        None => {
            let mut text = String::new();
            io::stdin()
                .read_to_string(&mut text)
                .map_err(|error| format!("reading values from stdin: {error}"))?;
            text
        }
    };
    let mut values = Vec::new();
    for token in text.split(|character: char| character.is_ascii_whitespace() || character == ',') {
        if token.is_empty() {
            continue;
        }
        let value: u32 = token
            .parse()
            .map_err(|_| format!("invalid unsigned 32-bit value `{token}`"))?;
        values.push(value);
    }
    Ok(values)
}

fn read_bytes(data: Option<String>, format: &str) -> Result<Vec<u8>, String> {
    match format {
        "hex" => match data {
            Some(data) => parse_hex(&data),
            None => {
                let mut text = String::new();
                io::stdin()
                    .read_to_string(&mut text)
                    .map_err(|error| format!("reading hexadecimal input from stdin: {error}"))?;
                parse_hex(&text)
            }
        },
        "binary" => {
            if data.is_some() {
                return Err("--data with binary input is ambiguous; pipe bytes on stdin".into());
            }
            let mut bytes = Vec::new();
            io::stdin()
                .read_to_end(&mut bytes)
                .map_err(|error| format!("reading binary input from stdin: {error}"))?;
            Ok(bytes)
        }
        other => Err(format!(
            "unknown input format `{other}` (use hex or binary)"
        )),
    }
}

fn parse_hex(input: &str) -> Result<Vec<u8>, String> {
    let compact = input
        .chars()
        .filter(|character| {
            !character.is_ascii_whitespace() && *character != ',' && *character != '_'
        })
        .collect::<String>();
    let compact = compact
        .strip_prefix("0x")
        .or_else(|| compact.strip_prefix("0X"))
        .unwrap_or(&compact);
    if compact.len() % 2 != 0 {
        return Err("hex input must contain an even number of digits".into());
    }
    let mut bytes = Vec::with_capacity(compact.len() / 2);
    for index in (0..compact.len()).step_by(2) {
        let byte = u8::from_str_radix(&compact[index..index + 2], 16)
            .map_err(|_| format!("invalid hex byte `{}`", &compact[index..index + 2]))?;
        bytes.push(byte);
    }
    Ok(bytes)
}

fn parse_usize(input: &str, label: &str) -> Result<usize, String> {
    input
        .parse()
        .map_err(|_| format!("invalid {label} `{input}`"))
}

fn json_usize(value: Option<&Value>, label: &str, field: &str) -> Result<usize, String> {
    value
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| format!("{label}: {field} must be a non-negative integer"))
}

fn width_mask(width: u8) -> u32 {
    match width {
        0 => 0,
        32 => u32::MAX,
        _ => (1u32 << width) - 1,
    }
}

fn to_hex(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        write!(&mut output, "{byte:02x}").expect("writing to String cannot fail");
    }
    output
}

fn join_values(values: &[u32]) -> String {
    values
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

struct XorShift64(u64);

impl XorShift64 {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }
}

fn print_help() {
    println!(
        "Parquet hybrid RLE/bit-packing codec\n\
         Usage:\n\
            parquet-hybrid-codec encode --bit-width N [--framing raw|levels|dictionary] [--expected N] [--data \"1,2,3\"] [--output-format hex|binary]\n\
            parquet-hybrid-codec decode --framing raw|levels|dictionary [--bit-width N] [--expected N] [--max-values N] [--input-format hex|binary] [--data HEX]\n\
            parquet-hybrid-codec verify --seed N --cases N --interop PATH\n\
         Encode reads decimal values from --data or stdin. Decode reads hex from --data/stdin by default, or binary bytes from stdin with --input-format binary. Decode reports consumed bytes and any trailing bytes. Dictionary streams carry their width byte."
    );
}
