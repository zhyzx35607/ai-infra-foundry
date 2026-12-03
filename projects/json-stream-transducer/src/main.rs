use json_stream_transducer::{Limits, Match, Projection, Stats, StreamExtractor};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::error::Error;
use std::io::{self, Read, Write};

const WORKLOAD_PATHS: [&str; 3] = ["$.records[*].id", "$.records[0].payload", "$.metadata.seed"];

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args().skip(1);
    let Some(command) = arguments.next() else {
        return Err("expected one of: project, workload, verify".into());
    };
    let rest = arguments.collect::<Vec<_>>();

    match command.as_str() {
        "project" => project_command(&rest),
        "workload" => workload_command(&rest),
        "verify" => verify_command(&rest),
        _ => Err(format!("unknown command {command:?}").into()),
    }
}

fn project_command(arguments: &[String]) -> Result<(), Box<dyn Error>> {
    let mut paths = Vec::new();
    let mut limits = Limits::default();
    let mut chunk_bytes = 8192usize;
    let mut position = 0;
    while position < arguments.len() {
        match arguments[position].as_str() {
            "--path" => paths.push(required_value(arguments, &mut position, "--path")?),
            "--max-depth" => {
                limits.max_nesting_depth = parse_value(arguments, &mut position, "--max-depth")?
            }
            "--max-buffered-input-bytes" => {
                limits.max_buffered_input_bytes =
                    parse_value(arguments, &mut position, "--max-buffered-input-bytes")?
            }
            "--max-output-bytes" => {
                limits.max_output_bytes =
                    parse_value(arguments, &mut position, "--max-output-bytes")?
            }
            "--max-buffered-capture-bytes" => {
                limits.max_buffered_capture_bytes =
                    parse_value(arguments, &mut position, "--max-buffered-capture-bytes")?
            }
            "--chunk-bytes" => {
                chunk_bytes = parse_value(arguments, &mut position, "--chunk-bytes")?
            }
            option => return Err(format!("unknown project option {option:?}").into()),
        }
    }
    if paths.is_empty() {
        return Err("project requires at least one --path".into());
    }
    if chunk_bytes == 0 {
        return Err("--chunk-bytes must be greater than zero".into());
    }

    let projection = Projection::compile(&paths)?;
    let mut extractor = StreamExtractor::new(projection, limits);
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let stdout = io::stdout();
    let mut output = io::BufWriter::new(stdout.lock());
    let mut buffer = vec![0; chunk_bytes];

    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        write_matches(&mut output, extractor.feed(&buffer[..count])?)?;
    }
    write_matches(&mut output, extractor.finish()?)?;
    output.flush()?;
    write_stats(&extractor.stats());
    Ok(())
}

fn write_matches(output: &mut impl Write, matches: Vec<Match>) -> io::Result<()> {
    for item in matches {
        let path = serde_json::to_string(&item.path)?;
        output.write_all(b"{\"path\":")?;
        output.write_all(path.as_bytes())?;
        output.write_all(b",\"value\":")?;
        output.write_all(&compact_json_value(&item.value))?;
        output.write_all(b"}\n")?;
    }
    Ok(())
}

fn compact_json_value(value: &[u8]) -> Vec<u8> {
    let mut compact = Vec::with_capacity(value.len());
    let mut in_string = false;
    let mut escaped = false;
    for byte in value {
        if in_string {
            compact.push(*byte);
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                in_string = false;
            }
        } else if byte.is_ascii_whitespace() {
            continue;
        } else {
            compact.push(*byte);
            if *byte == b'"' {
                in_string = true;
            }
        }
    }
    compact
}

fn write_stats(stats: &Stats) {
    eprintln!(
        "{}",
        json!({
            "bytes_consumed": stats.bytes_consumed,
            "peak_buffered_input": stats.peak_buffered_input,
            "peak_buffered_capture_bytes": stats.peak_buffered_capture_bytes,
            "emitted_bytes": stats.emitted_bytes,
        })
    );
}

fn workload_command(arguments: &[String]) -> Result<(), Box<dyn Error>> {
    let mut seed = 731u64;
    let mut records = 100_000usize;
    let mut payload_bytes = 48usize;
    let mut max_chunk_bytes = 4096usize;
    parse_workload_options(
        arguments,
        &mut seed,
        &mut records,
        &mut payload_bytes,
        &mut max_chunk_bytes,
    )?;
    if max_chunk_bytes == 0 {
        return Err("--max-chunk-bytes must be greater than zero".into());
    }

    let document = make_large_document(seed, records, payload_bytes)?;
    let projection = workload_projection()?;
    let (matches, stats) = extract_random_chunks(
        &document,
        projection,
        max_chunk_bytes,
        seed ^ 0x9e3779b97f4a7c15,
        workload_limits(),
    )?;
    let oracle_equivalent = equivalent_to_dom(&document, &matches)?;
    if !oracle_equivalent {
        return Err("streamed workload results differ from the DOM oracle".into());
    }
    if stats.peak_buffered_input > workload_limits().max_buffered_input_bytes {
        return Err("parser exceeded its configured input buffer limit".into());
    }

    println!(
        "{}",
        json!({
            "records": records,
            "seed": seed,
            "bytes_consumed": stats.bytes_consumed,
            "peak_buffered_input": stats.peak_buffered_input,
            "peak_buffered_capture_bytes": stats.peak_buffered_capture_bytes,
            "emitted_bytes": stats.emitted_bytes,
            "oracle_equivalent": oracle_equivalent,
            "nesting_limit": workload_limits().max_nesting_depth,
            "input_buffer_limit": workload_limits().max_buffered_input_bytes,
            "capture_buffer_limit": workload_limits().max_buffered_capture_bytes,
        })
    );
    Ok(())
}

fn verify_command(arguments: &[String]) -> Result<(), Box<dyn Error>> {
    let mut seed = 731u64;
    let mut cases = 200usize;
    let mut max_chunk_bytes = 17usize;
    let mut position = 0;
    while position < arguments.len() {
        match arguments[position].as_str() {
            "--seed" => seed = parse_value(arguments, &mut position, "--seed")?,
            "--cases" => cases = parse_value(arguments, &mut position, "--cases")?,
            "--max-chunk-bytes" => {
                max_chunk_bytes = parse_value(arguments, &mut position, "--max-chunk-bytes")?
            }
            option => return Err(format!("unknown verify option {option:?}").into()),
        }
    }
    if cases == 0 {
        return Err("--cases must be greater than zero".into());
    }
    if max_chunk_bytes == 0 {
        return Err("--max-chunk-bytes must be greater than zero".into());
    }

    let limits = workload_limits();
    let mut random = Rng::new(seed);
    let mut totals = Stats::default();
    let mut oracle_equivalent = true;
    for case_index in 0..cases {
        let document = make_random_document(&mut random, case_index)?;
        let projection = workload_projection()?;
        let (matches, stats) = extract_random_chunks(
            &document,
            projection,
            max_chunk_bytes,
            random.next_u64(),
            limits.clone(),
        )?;
        oracle_equivalent &= equivalent_to_dom(&document, &matches)?;
        totals.bytes_consumed += stats.bytes_consumed;
        totals.peak_buffered_input = totals.peak_buffered_input.max(stats.peak_buffered_input);
        totals.peak_buffered_capture_bytes = totals
            .peak_buffered_capture_bytes
            .max(stats.peak_buffered_capture_bytes);
        totals.emitted_bytes += stats.emitted_bytes;
    }
    let limits_enforced = probe_limits()?;
    if !oracle_equivalent || !limits_enforced {
        return Err("verification failed".into());
    }

    println!(
        "{}",
        json!({
            "cases": cases,
            "bytes_consumed": totals.bytes_consumed,
            "peak_buffered_input": totals.peak_buffered_input,
            "peak_buffered_capture_bytes": totals.peak_buffered_capture_bytes,
            "emitted_bytes": totals.emitted_bytes,
            "oracle_equivalent": oracle_equivalent,
            "limits_enforced": limits_enforced,
            "max_nesting_depth": limits.max_nesting_depth,
            "max_buffered_input_bytes": limits.max_buffered_input_bytes,
            "max_buffered_capture_bytes": limits.max_buffered_capture_bytes,
        })
    );
    Ok(())
}

fn parse_workload_options(
    arguments: &[String],
    seed: &mut u64,
    records: &mut usize,
    payload_bytes: &mut usize,
    max_chunk_bytes: &mut usize,
) -> Result<(), Box<dyn Error>> {
    let mut position = 0;
    while position < arguments.len() {
        match arguments[position].as_str() {
            "--seed" => *seed = parse_value(arguments, &mut position, "--seed")?,
            "--records" => *records = parse_value(arguments, &mut position, "--records")?,
            "--payload-bytes" => {
                *payload_bytes = parse_value(arguments, &mut position, "--payload-bytes")?
            }
            "--max-chunk-bytes" => {
                *max_chunk_bytes = parse_value(arguments, &mut position, "--max-chunk-bytes")?
            }
            option => return Err(format!("unknown workload option {option:?}").into()),
        }
    }
    Ok(())
}

fn required_value(
    arguments: &[String],
    position: &mut usize,
    option: &str,
) -> Result<String, Box<dyn Error>> {
    *position += 1;
    let value = arguments
        .get(*position)
        .ok_or_else(|| format!("{option} requires a value"))?
        .clone();
    *position += 1;
    Ok(value)
}

fn parse_value<T: std::str::FromStr>(
    arguments: &[String],
    position: &mut usize,
    option: &str,
) -> Result<T, Box<dyn Error>>
where
    T::Err: Error + 'static,
{
    required_value(arguments, position, option)?
        .parse::<T>()
        .map_err(|error| Box::new(error) as Box<dyn Error>)
}

fn workload_projection() -> Result<Projection, Box<dyn Error>> {
    let paths = WORKLOAD_PATHS
        .iter()
        .map(|path| (*path).to_owned())
        .collect::<Vec<_>>();
    Ok(Projection::compile(&paths)?)
}

fn workload_limits() -> Limits {
    Limits {
        max_nesting_depth: 16,
        max_buffered_input_bytes: 4096,
        max_output_bytes: 1024 * 1024,
        max_buffered_capture_bytes: 4 * 1024 * 1024,
    }
}

fn extract_random_chunks(
    document: &[u8],
    projection: Projection,
    max_chunk_bytes: usize,
    seed: u64,
    limits: Limits,
) -> Result<(Vec<Match>, Stats), Box<dyn Error>> {
    let mut stream = StreamExtractor::new(projection, limits.clone());
    let mut random = Rng::new(seed);
    let mut matches = Vec::new();
    let mut offset = 0;
    while offset < document.len() {
        let chunk_size = 1 + random.below(max_chunk_bytes);
        let end = (offset + chunk_size).min(document.len());
        matches.extend(stream.feed(&document[offset..end])?);
        offset = end;
    }
    matches.extend(stream.finish()?);
    let stats = stream.stats();
    if stats.bytes_consumed != document.len() as u64 {
        return Err("stream parser byte count differs from input length".into());
    }
    if stats.peak_buffered_input > limits.max_buffered_input_bytes {
        return Err("stream parser exceeded its input buffer limit".into());
    }
    if stats.peak_buffered_capture_bytes > limits.max_buffered_capture_bytes {
        return Err("stream parser exceeded its capture buffer limit".into());
    }
    Ok((matches, stats))
}

fn make_large_document(
    seed: u64,
    record_count: usize,
    payload_bytes: usize,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut output = format!("{{\"metadata\":{{\"seed\":{seed}}},\"records\":[");
    let payload = "x".repeat(payload_bytes);
    let payload_json = serde_json::to_string(&payload)?;
    for index in 0..record_count {
        if index > 0 {
            output.push(',');
        }
        let active = index % 2 == 0;
        output.push_str(&format!(
            "{{\"id\":{index},\"payload\":{{\"text\":{payload_json},\"active\":{active}}}}}"
        ));
    }
    output.push_str("]}");
    Ok(output.into_bytes())
}

fn make_random_document(random: &mut Rng, case_index: usize) -> Result<Vec<u8>, Box<dyn Error>> {
    let record_count = 1 + random.below(8);
    let seed = random.next_u64() & 0x7fff_ffff;
    let mut records = Vec::with_capacity(record_count);
    for index in 0..record_count {
        let marker = random.next_u64();
        records.push(json!({
            "id": (case_index as u64) * 16 + index as u64,
            "payload": {
                "active": marker & 1 == 1,
                "text": format!("case-{case_index}-row-{index}-quote\"-line\n雪-{}", marker & 0xffff),
                "samples": [marker & 255, null, (marker >> 8) & 255],
            }
        }));
    }
    let document = json!({
        "metadata": { "seed": seed },
        "records": records,
    });
    Ok(serde_json::to_vec(&document)?)
}

fn equivalent_to_dom(document: &[u8], matches: &[Match]) -> Result<bool, Box<dyn Error>> {
    let dom: Value = serde_json::from_slice(document)?;
    let records = dom
        .get("records")
        .and_then(Value::as_array)
        .ok_or("generated document has no records array")?;
    let seed = dom
        .get("metadata")
        .and_then(|metadata| metadata.get("seed"))
        .ok_or("generated document has no metadata seed")?;

    let mut expected = BTreeMap::<String, Vec<Value>>::new();
    let ids = records
        .iter()
        .map(|record| {
            record
                .get("id")
                .cloned()
                .ok_or("generated record has no id")
        })
        .collect::<Result<Vec<_>, _>>()?;
    expected.insert(WORKLOAD_PATHS[0].to_owned(), ids);
    if let Some(first) = records.first() {
        expected.insert(
            WORKLOAD_PATHS[1].to_owned(),
            vec![first
                .get("payload")
                .cloned()
                .ok_or("generated first record has no payload")?],
        );
    }
    expected.insert(WORKLOAD_PATHS[2].to_owned(), vec![seed.clone()]);

    let mut actual = BTreeMap::<String, Vec<Value>>::new();
    for item in matches {
        let value: Value = serde_json::from_slice(&item.value)?;
        actual.entry(item.path.clone()).or_default().push(value);
    }
    Ok(actual == expected)
}

fn probe_limits() -> Result<bool, Box<dyn Error>> {
    let projection = Projection::compile(&["$".to_owned()])?;
    let mut input_limited = StreamExtractor::new(
        projection,
        Limits {
            max_buffered_input_bytes: 8,
            max_output_bytes: 1024,
            ..Limits::default()
        },
    );
    let input_rejected = input_limited
        .feed(br#"{"x":"this token is longer than eight bytes"}"#)
        .is_err();

    let projection = Projection::compile(&["$".to_owned()])?;
    let mut depth_limited = StreamExtractor::new(
        projection,
        Limits {
            max_nesting_depth: 2,
            ..Limits::default()
        },
    );
    let depth_rejected = depth_limited.feed(b"[[[0]]]").is_err();
    Ok(input_rejected && depth_rejected)
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next_u64() as usize) % limit
    }
}
