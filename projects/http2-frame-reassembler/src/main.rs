use http2_frame_reassembler::{Analyzer, Direction};
use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InputFormat {
    Hex,
    Binary,
    Transcript,
}

struct Options {
    format: InputFormat,
    direction: Direction,
    input: Option<PathBuf>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("http2-frame-reassembler: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let options = parse_args()?;
    let bytes = read_input(options.input.as_ref())?;
    let mut analyzer = Analyzer::new();

    match options.format {
        InputFormat::Binary => feed_in_chunks(&mut analyzer, options.direction, &bytes)?,
        InputFormat::Hex => {
            let decoded = parse_hex(std::str::from_utf8(&bytes)?)?;
            feed_in_chunks(&mut analyzer, options.direction, &decoded)?;
        }
        InputFormat::Transcript => {
            let text = std::str::from_utf8(&bytes)?;
            replay_transcript(&mut analyzer, text, options.direction)?;
        }
    }

    let stdout = io::stdout();
    let mut output = stdout.lock();
    serde_json::to_writer(&mut output, &analyzer.finish())?;
    output.write_all(b"\n")?;
    Ok(())
}

fn parse_args() -> Result<Options, Box<dyn Error>> {
    let mut format = InputFormat::Hex;
    let mut direction = Direction::ClientToServer;
    let mut input = None;
    let mut args = env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            "--format" => {
                let value = args
                    .next()
                    .ok_or("--format requires hex, binary, or transcript")?;
                format = match value.as_str() {
                    "hex" => InputFormat::Hex,
                    "binary" | "bin" => InputFormat::Binary,
                    "transcript" | "text" => InputFormat::Transcript,
                    _ => {
                        return Err(format!(
                            "unknown format {value:?}; expected hex, binary, or transcript"
                        )
                        .into())
                    }
                };
            }
            "--direction" => {
                let value = args.next().ok_or("--direction requires client or server")?;
                direction = parse_direction(&value)?;
            }
            "--input" => {
                let value = args.next().ok_or("--input requires a path")?;
                if input.replace(PathBuf::from(value)).is_some() {
                    return Err("input path was provided more than once".into());
                }
            }
            "-" => {
                if input.replace(PathBuf::from("-")).is_some() {
                    return Err("input path was provided more than once".into());
                }
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown option {value:?}; use --help for usage").into());
            }
            value => {
                if input.replace(PathBuf::from(value)).is_some() {
                    return Err("only one input path may be provided".into());
                }
            }
        }
    }

    Ok(Options {
        format,
        direction,
        input,
    })
}

fn parse_direction(value: &str) -> Result<Direction, Box<dyn Error>> {
    match value.to_ascii_lowercase().as_str() {
        "client" | "c" | "c2s" | "client-to-server" => Ok(Direction::ClientToServer),
        "server" | "s" | "s2c" | "server-to-client" => Ok(Direction::ServerToClient),
        _ => Err(format!("unknown direction {value:?}; expected client or server").into()),
    }
}

fn read_input(path: Option<&PathBuf>) -> Result<Vec<u8>, io::Error> {
    match path {
        Some(path) if path.as_os_str() != "-" => fs::read(path),
        _ => {
            let mut bytes = Vec::new();
            io::stdin().read_to_end(&mut bytes)?;
            Ok(bytes)
        }
    }
}

fn feed_in_chunks(
    analyzer: &mut Analyzer,
    direction: Direction,
    bytes: &[u8],
) -> Result<(), Box<dyn Error>> {
    for chunk in bytes.chunks(4096) {
        analyzer.feed(direction, chunk).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("analysis failed: {error}"),
            )
        })?;
    }
    Ok(())
}

fn replay_transcript(
    analyzer: &mut Analyzer,
    transcript: &str,
    default_direction: Direction,
) -> Result<(), Box<dyn Error>> {
    for (line_number, line) in transcript.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }

        let (direction, data) =
            if let Some(data) = line.strip_prefix("C>").or_else(|| line.strip_prefix("c>")) {
                (Direction::ClientToServer, data)
            } else if let Some(data) = line.strip_prefix("S>").or_else(|| line.strip_prefix("s>")) {
                (Direction::ServerToClient, data)
            } else {
                (default_direction, line)
            };

        let decoded = parse_hex(data).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "invalid hex on transcript line {}: {error}",
                    line_number + 1
                ),
            )
        })?;
        if !decoded.is_empty() {
            analyzer.feed(direction, &decoded).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "analysis failed on transcript line {}: {error}",
                        line_number + 1
                    ),
                )
            })?;
        }
    }
    Ok(())
}

fn parse_hex(text: &str) -> Result<Vec<u8>, String> {
    let mut digits = Vec::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0;

    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() || matches!(byte, b':' | b'-' | b',' | b'_') {
            index += 1;
            continue;
        }
        if byte == b'0' && index + 1 < bytes.len() && matches!(bytes[index + 1], b'x' | b'X') {
            index += 2;
            continue;
        }
        if !byte.is_ascii_hexdigit() {
            return Err(format!("unexpected character {:?}", char::from(byte)));
        }
        digits.push(byte);
        index += 1;
    }

    if digits.len() % 2 != 0 {
        return Err("hex input has an odd number of digits".to_owned());
    }

    let mut decoded = Vec::with_capacity(digits.len() / 2);
    let (pairs, _) = digits.as_chunks::<2>();
    for pair in pairs {
        let high = hex_value(pair[0]);
        let low = hex_value(pair[1]);
        decoded.push((high << 4) | low);
    }
    Ok(decoded)
}

fn hex_value(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => unreachable!("parse_hex validated hexadecimal digits"),
    }
}

fn print_usage() {
    println!(
        "Usage: http2-frame-reassembler [--format hex|binary|transcript] [--direction client|server] [FILE|-]\n\
         Reads FILE or stdin and prints a deterministic JSON analysis report.\n\
         Hex input accepts whitespace and : - , _ separators. Transcript lines may start\n\
         with C> or S> to identify client-to-server or server-to-client fragments."
    );
}
