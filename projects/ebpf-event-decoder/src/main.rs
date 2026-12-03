use ebpf_event_decoder::{DecodeBatch, DecodeConfig, Endianness, PerfDecoder, RingDecoder};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::PathBuf;

const RING_CONTAINER_MAGIC: &[u8; 4] = b"EBR1";
const DEFAULT_RING_CAPACITY: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Auto,
    Ring,
    Perf,
}

enum OutputMode {
    Decode,
    Summarize,
    Inspect,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("ebpf-event-decoder: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let command = args.next().ok_or_else(usage)?;
    if command == "generate" {
        let path = args.next().map(PathBuf::from).unwrap_or_else(|| {
            PathBuf::from("projects/ebpf-event-decoder/fixtures/wrapped-lossy-ring.bin")
        });
        let capacity = args
            .next()
            .map(|value| parse_usize(&value, "ring capacity"))
            .transpose()?
            .unwrap_or(DEFAULT_RING_CAPACITY);
        if args.next().is_some() {
            return Err(usage());
        }
        let bytes = make_wrapped_ring_fixture(capacity)?;
        fs::write(&path, bytes).map_err(|error| format!("write {}: {error}", path.display()))?;
        println!("generated {}", path.display());
        return Ok(());
    }

    let mode = match command.as_str() {
        "decode" => OutputMode::Decode,
        "summarize" | "summary" => OutputMode::Summarize,
        "inspect" => OutputMode::Inspect,
        _ => return Err(usage()),
    };
    let path = PathBuf::from(args.next().ok_or_else(usage)?);
    let mut format = Format::Auto;
    let mut config = DecodeConfig::default();
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--json" => {}
            "--format" => {
                format = match args.next().as_deref() {
                    Some("auto") => Format::Auto,
                    Some("ring") => Format::Ring,
                    Some("perf") => Format::Perf,
                    _ => return Err("--format expects auto, ring, or perf".into()),
                }
            }
            "--endian" => {
                config.endianness = match args.next().as_deref() {
                    Some("little") | Some("le") => Endianness::Little,
                    Some("big") | Some("be") => Endianness::Big,
                    _ => return Err("--endian expects little or big".into()),
                }
            }
            "--alignment" => {
                config.alignment = parse_usize(
                    &args.next().ok_or("--alignment requires a value")?,
                    "alignment",
                )?;
            }
            "--max-record" => {
                config.max_record_size = parse_usize(
                    &args.next().ok_or("--max-record requires a value")?,
                    "maximum record size",
                )?;
            }
            "--max-buffer" => {
                config.max_buffer_size = parse_usize(
                    &args.next().ok_or("--max-buffer requires a value")?,
                    "maximum buffer size",
                )?;
            }
            _ => return Err(format!("unknown option {argument}\n{}", usage())),
        }
    }
    config.validate()?;

    let input = File::open(&path).map_err(|error| format!("open {}: {error}", path.display()))?;
    decode_input(input, format, config, mode)
}

fn decode_input(
    input: File,
    format: Format,
    config: DecodeConfig,
    mode: OutputMode,
) -> Result<(), String> {
    let mut reader = BufReader::new(input);
    let mut prefix = [0u8; 8];
    let mut prefix_len = 0;
    while prefix_len < prefix.len() {
        let count = reader
            .read(&mut prefix[prefix_len..])
            .map_err(|error| format!("read input: {error}"))?;
        if count == 0 {
            break;
        }
        prefix_len += count;
    }
    let is_container =
        prefix_len >= 4 && &prefix[..4] == RING_CONTAINER_MAGIC && format != Format::Perf;

    let mut summary = Summary::default();
    if is_container {
        if prefix_len < 8 {
            return Err("truncated EBR1 ring container header".into());
        }
        let mut metadata = [0u8; 12];
        metadata[..4].copy_from_slice(&prefix[4..8]);
        reader
            .read_exact(&mut metadata[4..])
            .map_err(|error| format!("truncated EBR1 ring container header: {error}"))?;
        let capacity = read_u32_le(&metadata[0..4]) as usize;
        let start = read_u32_le(&metadata[4..8]) as usize;
        let length = read_u32_le(&metadata[8..12]) as usize;
        if capacity == 0
            || capacity > config.max_buffer_size
            || start >= capacity
            || length > capacity
        {
            return Err("invalid EBR1 ring container bounds".into());
        }
        let mut storage = vec![0u8; capacity];
        reader
            .read_exact(&mut storage)
            .map_err(|error| format!("truncated EBR1 ring storage: {error}"))?;
        let mut trailing = [0u8; 1];
        if reader
            .read(&mut trailing)
            .map_err(|error| format!("read input: {error}"))?
            != 0
        {
            return Err("extra bytes after EBR1 ring storage".into());
        }
        let mut decoder = RingDecoder::new(config);
        summary.accept(decoder.feed_circular(&storage, start, length), &mode)?;
        summary.accept(decoder.finish(), &mode)?;
    } else {
        let selected_format = match format {
            Format::Auto => {
                if looks_like_perf_header(&prefix[..prefix_len], config.endianness, &config) {
                    Format::Perf
                } else {
                    Format::Ring
                }
            }
            Format::Ring => Format::Ring,
            Format::Perf => Format::Perf,
        };
        match selected_format {
            Format::Perf => {
                let mut decoder = PerfDecoder::new(config);
                if prefix_len > 0 {
                    summary.accept(decoder.feed(&prefix[..prefix_len]), &mode)?;
                }
                feed_remaining(&mut reader, &mut decoder, &mut summary, &mode)?;
                summary.accept(decoder.finish(), &mode)?;
            }
            _ => {
                let mut decoder = RingDecoder::new(config);
                if prefix_len > 0 {
                    summary.accept(decoder.feed(&prefix[..prefix_len]), &mode)?;
                }
                feed_remaining(&mut reader, &mut decoder, &mut summary, &mode)?;
                summary.accept(decoder.finish(), &mode)?;
            }
        }
    }
    if matches!(mode, OutputMode::Summarize) {
        print_json_line(&summary.as_json())?;
    }
    Ok(())
}

fn feed_remaining<R: Read>(
    reader: &mut R,
    decoder: &mut impl IncrementalDecoder,
    summary: &mut Summary,
    mode: &OutputMode,
) -> Result<(), String> {
    let mut buffer = [0u8; 8192];
    loop {
        let count = reader
            .read(&mut buffer)
            .map_err(|error| format!("read input: {error}"))?;
        if count == 0 {
            return Ok(());
        }
        summary.accept(decoder.feed(&buffer[..count]), mode)?;
    }
}

trait IncrementalDecoder {
    fn feed(&mut self, bytes: &[u8]) -> DecodeBatch;
}

impl IncrementalDecoder for RingDecoder {
    fn feed(&mut self, bytes: &[u8]) -> DecodeBatch {
        RingDecoder::feed(self, bytes)
    }
}

impl IncrementalDecoder for PerfDecoder {
    fn feed(&mut self, bytes: &[u8]) -> DecodeBatch {
        PerfDecoder::feed(self, bytes)
    }
}

#[derive(Default)]
struct Summary {
    events: u64,
    diagnostics: u64,
    diagnostic_kinds: BTreeMap<String, u64>,
}

impl Summary {
    fn accept(&mut self, batch: DecodeBatch, mode: &OutputMode) -> Result<(), String> {
        self.events += batch.events.len() as u64;
        self.diagnostics += batch.diagnostics.len() as u64;
        let mut output = Vec::new();
        for event in batch.events {
            if matches!(mode, OutputMode::Decode) {
                let offset = event.offset;
                let value = serde_json::to_value(event).map_err(|error| error.to_string())?;
                output.push((offset, 1u8, json!({"record": "event", "data": value})));
            }
        }
        for diagnostic in batch.diagnostics {
            let offset = diagnostic.offset;
            let kind = serde_json::to_value(diagnostic.kind)
                .map_err(|error| error.to_string())?
                .as_str()
                .ok_or_else(|| "diagnostic kind did not serialize as a string".to_owned())?
                .to_owned();
            *self.diagnostic_kinds.entry(kind).or_default() += 1;
            if matches!(mode, OutputMode::Decode | OutputMode::Inspect) {
                let value = serde_json::to_value(diagnostic).map_err(|error| error.to_string())?;
                output.push((offset, 0u8, json!({"record": "diagnostic", "data": value})));
            }
        }
        output.sort_by_key(|(offset, priority, _)| (*offset, *priority));
        for (_, _, value) in output {
            print_json_line(&value)?;
        }
        Ok(())
    }

    fn as_json(&self) -> Value {
        json!({
            "record": "summary",
            "events": self.events,
            "diagnostics": self.diagnostics,
            "diagnostic_kinds": self.diagnostic_kinds,
        })
    }
}

fn print_json_line(value: &Value) -> Result<(), String> {
    let stdout = io::stdout();
    let mut output = stdout.lock();
    serde_json::to_writer(&mut output, value).map_err(|error| error.to_string())?;
    output.write_all(b"\n").map_err(|error| error.to_string())
}

fn make_wrapped_ring_fixture(capacity: usize) -> Result<Vec<u8>, String> {
    if capacity < 192 || capacity > u32::MAX as usize {
        return Err("ring capacity must be between 192 and 4294967295".into());
    }
    let mut stream = Vec::new();
    append_ring_record(
        &mut stream,
        &process_event(40, 412, 1, "synthetic-worker"),
        0,
    );
    append_ring_record(&mut stream, &custom_event(41, 7, b"discarded"), 0x4000_0000);
    append_ring_record(&mut stream, &syscall_event(42, 412, 59, 0), 0);
    append_ring_record(&mut stream, &network_event(43, 412), 0);
    append_ring_record(&mut stream, b"in-progress", 0x8000_0000);
    if stream.len() > capacity {
        return Err(format!(
            "ring capacity {capacity} is too small for generated records"
        ));
    }

    let start = (capacity - 32) & !7usize;
    let mut storage = vec![0u8; capacity];
    for (index, byte) in stream.iter().enumerate() {
        storage[(start + index) % capacity] = *byte;
    }
    let mut container = Vec::with_capacity(16 + capacity);
    container.extend_from_slice(RING_CONTAINER_MAGIC);
    container.extend_from_slice(&(capacity as u32).to_le_bytes());
    container.extend_from_slice(&(start as u32).to_le_bytes());
    container.extend_from_slice(&(stream.len() as u32).to_le_bytes());
    container.extend_from_slice(&storage);
    Ok(container)
}

fn append_ring_record(stream: &mut Vec<u8>, payload: &[u8], flags: u32) {
    let header = (payload.len() as u32) | flags;
    stream.extend_from_slice(&header.to_le_bytes());
    stream.extend_from_slice(&0u32.to_le_bytes());
    stream.extend_from_slice(payload);
    let padding = (8 - stream.len() % 8) % 8;
    stream.resize(stream.len() + padding, 0);
}

fn event_header(kind: u8, sequence: u64, body: &[u8]) -> Vec<u8> {
    let mut event = Vec::with_capacity(16 + body.len());
    event.extend_from_slice(b"EBPF");
    event.push(1);
    event.push(kind);
    event.extend_from_slice(&0u16.to_le_bytes());
    event.extend_from_slice(&sequence.to_le_bytes());
    event.extend_from_slice(body);
    event
}

fn process_event(sequence: u64, pid: u32, ppid: u32, executable: &str) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&pid.to_le_bytes());
    body.extend_from_slice(&ppid.to_le_bytes());
    body.extend_from_slice(&(executable.len() as u16).to_le_bytes());
    body.extend_from_slice(executable.as_bytes());
    event_header(1, sequence, &body)
}

fn custom_event(sequence: u64, type_id: u32, bytes: &[u8]) -> Vec<u8> {
    let mut body = type_id.to_le_bytes().to_vec();
    body.extend_from_slice(bytes);
    event_header(4, sequence, &body)
}

fn syscall_event(sequence: u64, pid: u32, syscall_nr: i32, result: i64) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&pid.to_le_bytes());
    body.extend_from_slice(&syscall_nr.to_le_bytes());
    body.extend_from_slice(&result.to_le_bytes());
    event_header(2, sequence, &body)
}

fn network_event(sequence: u64, pid: u32) -> Vec<u8> {
    let local = b"local-endpoint";
    let remote = b"remote-endpoint";
    let mut body = Vec::new();
    body.extend_from_slice(&pid.to_le_bytes());
    body.push(6);
    body.push(1);
    body.extend_from_slice(&51324u16.to_le_bytes());
    body.extend_from_slice(&443u16.to_le_bytes());
    body.push(local.len() as u8);
    body.extend_from_slice(local);
    body.push(remote.len() as u8);
    body.extend_from_slice(remote);
    event_header(3, sequence, &body)
}

fn parse_usize(value: &str, label: &str) -> Result<usize, String> {
    value
        .parse()
        .map_err(|_| format!("invalid {label}: {value}"))
}

fn read_u32_le(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().expect("four-byte field"))
}

fn looks_like_perf_header(bytes: &[u8], endianness: Endianness, config: &DecodeConfig) -> bool {
    if bytes.len() < 8 {
        return false;
    }
    let size_bytes = [bytes[6], bytes[7]];
    let size = match endianness {
        Endianness::Little => u16::from_le_bytes(size_bytes),
        Endianness::Big => u16::from_be_bytes(size_bytes),
    } as usize;
    let record_type = match endianness {
        Endianness::Little => u32::from_le_bytes(bytes[0..4].try_into().expect("four bytes")),
        Endianness::Big => u32::from_be_bytes(bytes[0..4].try_into().expect("four bytes")),
    };
    size >= 8 && size <= config.max_record_size && record_type < (1 << 30)
}

fn usage() -> String {
    "usage: ebpf-event-decoder decode|summarize|inspect FILE [--format auto|ring|perf] [--endian little|big] [--alignment N] [--max-record N] [--max-buffer N] [--json]\n       ebpf-event-decoder generate [FILE] [RING_CAPACITY]".into()
}
