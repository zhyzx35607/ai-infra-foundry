use std::io::{self, Read, Write};
use std::process;
use tls_record_flight_analyzer::{Analyzer, Direction, Limits};

#[derive(Clone, Copy)]
enum Encoding {
    Binary,
    Hex,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("tls-flight: {error}");
        process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let (encoding, direction, limits) = parse_args()?;
    let mut analyzer = Analyzer::new(limits);
    match encoding {
        Encoding::Binary => feed_binary(&mut analyzer, direction, limits.max_total_input)?,
        Encoding::Hex => feed_hex(&mut analyzer, direction, limits.max_total_input)?,
    }

    let summary = analyzer.finish();
    let stdout = io::stdout();
    let mut output = stdout.lock();
    serde_json::to_writer(&mut output, &summary).map_err(|error| error.to_string())?;
    output.write_all(b"\n").map_err(|error| error.to_string())?;
    Ok(())
}

fn parse_args() -> Result<(Encoding, Direction, Limits), String> {
    let mut encoding = Encoding::Binary;
    let mut direction = Direction::ClientToServer;
    let mut limits = Limits::default();
    let mut args = std::env::args().skip(1);

    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--help" | "-h" => {
                println!(
                    "Usage: tls-flight [--encoding binary|hex] [--direction client_to_server|server_to_client] [--max-record-size N] [--max-message-size N] [--max-total-input N] [--max-record-count N] [--max-handshake-message-count N]\nReads one stream from stdin and writes a JSON analysis summary."
                );
                process::exit(0);
            }
            "--encoding" => {
                encoding = match value(&mut args, &argument)?.as_str() {
                    "binary" => Encoding::Binary,
                    "hex" => Encoding::Hex,
                    other => {
                        return Err(format!("unsupported encoding {other:?}; use binary or hex"))
                    }
                };
            }
            "--direction" => {
                direction = match value(&mut args, &argument)?.as_str() {
                    "client_to_server" => Direction::ClientToServer,
                    "server_to_client" => Direction::ServerToClient,
                    other => {
                        return Err(format!(
                        "unsupported direction {other:?}; use client_to_server or server_to_client"
                    ))
                    }
                };
            }
            "--max-record-size" => {
                limits.max_record_size = number(&mut args, &argument)?;
            }
            "--max-message-size" => {
                limits.max_message_size = number(&mut args, &argument)?;
            }
            "--max-total-input" => {
                limits.max_total_input = number(&mut args, &argument)?;
            }
            "--max-record-count" => {
                limits.max_record_count = number(&mut args, &argument)?;
            }
            "--max-handshake-message-count" => {
                limits.max_handshake_message_count = number(&mut args, &argument)?;
            }
            _ => return Err(format!("unknown option {argument:?}; use --help for usage")),
        }
    }
    Ok((encoding, direction, limits))
}

fn value(args: &mut impl Iterator<Item = String>, option: &str) -> Result<String, String> {
    args.next()
        .ok_or_else(|| format!("{option} requires a value"))
}

fn number(args: &mut impl Iterator<Item = String>, option: &str) -> Result<usize, String> {
    value(args, option)?
        .parse::<usize>()
        .map_err(|_| format!("{option} must be a non-negative integer"))
}

fn feed_binary(
    analyzer: &mut Analyzer,
    direction: Direction,
    max_total_input: usize,
) -> Result<(), String> {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut bytes = [0u8; 8192];
    let mut total = 0usize;

    loop {
        let remaining = max_total_input - total;
        let read_limit = remaining.saturating_add(1).min(bytes.len()).max(1);
        let count = input
            .read(&mut bytes[..read_limit])
            .map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        if count > remaining {
            return Err(format!(
                "input exceeds configured total-input limit ({max_total_input} bytes)"
            ));
        }
        analyzer
            .feed(direction, &bytes[..count])
            .map_err(|error| error.to_string())?;
        total += count;
    }
    Ok(())
}

fn feed_hex(
    analyzer: &mut Analyzer,
    direction: Direction,
    max_total_input: usize,
) -> Result<(), String> {
    const CHUNK_SIZE: usize = 8192;
    let stdin = io::stdin();
    let mut bytes = Vec::with_capacity(CHUNK_SIZE);
    let mut total = 0usize;
    let mut high_nibble = None;

    for byte in stdin.lock().bytes() {
        let byte = byte.map_err(|error| error.to_string())?;
        if byte.is_ascii_whitespace() {
            continue;
        }
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return Err(format!("invalid hexadecimal byte 0x{byte:02x}")),
        };
        if let Some(high) = high_nibble.take() {
            if total.saturating_add(bytes.len()) >= max_total_input {
                return Err(format!(
                    "input exceeds configured total-input limit ({max_total_input} bytes)"
                ));
            }
            bytes.push((high << 4) | digit);
            if bytes.len() == CHUNK_SIZE {
                analyzer
                    .feed(direction, &bytes)
                    .map_err(|error| error.to_string())?;
                total += bytes.len();
                bytes.clear();
            }
        } else {
            high_nibble = Some(digit);
        }
    }

    if high_nibble.is_some() {
        return Err("hex input must contain an even number of digits".into());
    }
    if !bytes.is_empty() {
        analyzer
            .feed(direction, &bytes)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}
